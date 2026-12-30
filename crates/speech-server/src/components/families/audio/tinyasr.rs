use anyhow::{ensure, Context, Result};
use sha2::{Digest, Sha256};
use std::io::Read;

#[derive(Clone, Copy)]
pub(crate) struct Pin(pub usize, pub &'static str);

pub(crate) const VAD: Pin = Pin(1936861, "4f4fd094f7d05a852d037c5c190c91fd2c0b87047f4f788da63ad7322e7fbc13");

// TelegramMessenger/TinyASR@7a22af6ecb5b28aab96afb92be6b528b079a4d7d models/
pub(crate) const PACKS: &[(&str, &str, Pin)] = &[
    ("tinyasr-am", "am.tzf.gz", Pin(36730123, "51a75b6df8bdc1b1d220015c5a9849499dfe63b8e1c59b7e9d4fa5777f6bb827")),
    ("tinyasr-ar", "ar.tzf.gz", Pin(31288180, "ab77dcb6a17fd2b4b0d0ecf1534f6b1147ab28dbabcd6e5a4c4340bdd5eeb4e3")),
    ("tinyasr-be", "be.tzf.gz", Pin(36771925, "550c75a2e67f7d9a8f9a294a30d174ea3d4e6823035ce7905581f034c406f744")),
    ("tinyasr-bg-sr-hr-bs-sl-mk", "bg-sr-hr-bs-sl-mk.tzf.gz", Pin(36792910, "5a0818f88129b4ca15a6e5684901329a056661d9b8b8025d69ac8bb242d9d189")),
    ("tinyasr-bn", "bn.tzf.gz", Pin(35834382, "acf676cdf33b97072f83224a5af7af105f1a4d86d7e448b6a4afc5d387cba791")),
    ("tinyasr-el", "el.tzf.gz", Pin(35845004, "d3f8672c1908d2bcc34c92ee33b32ea89deea0c0e94559b923d5b4a7f3cc2361")),
    ("tinyasr-en-es-it-pt", "en-es-it-pt.tzf.gz", Pin(32201841, "7f2dcfcf16abd076769291aff538afa48ae08697c1ec69b90c7b9896f28b2e20")),
    ("tinyasr-en-fa", "en-fa.tzf.gz", Pin(30111631, "026ec5da9f9eede7619f2c18e1fe2766a389dd6368f998572d2edc7cb9e36411")),
    ("tinyasr-en-km", "en-km.tzf.gz", Pin(30127841, "3c967ecf85208ef859f8610084df306b844f01a82f072aeda1413f960774d590")),
    ("tinyasr-en-ru-uk", "en-ru-uk.tzf.gz", Pin(33400935, "5215d4e6c90b9c119f1267862d83833ba5b6ea9c28c5df4ebefe4265e26f2f53")),
    ("tinyasr-fa", "fa.tzf.gz", Pin(35815690, "88dce8f9af55e337f325834222808017fe5764a35e5a8ac52375b4779808e71f")),
    ("tinyasr-fr-de", "fr-de.tzf.gz", Pin(32274593, "bad824503ae2250abab9004e36e863746e540209e01200a2294314e185a6b226")),
    ("tinyasr-gu-bn-pa-si-or-as", "gu-bn-pa-si-or-as.tzf.gz", Pin(38290793, "5199fb8981ed019731d7baa1b078043607814b9c10ee76f0ef741a4583d9c83d")),
    ("tinyasr-he", "he.tzf.gz", Pin(37799563, "dcda824d137c690816796803af6dfccaab82beb3a1d9387e446803b12aa2d365")),
    ("tinyasr-hi-mr-ur", "hi-mr-ur.tzf.gz", Pin(31845582, "e3e961db0dfb0fc7508b70015280a1e7aae97d5a458840ca08b7d475e59a94ed")),
    ("tinyasr-hu-fi-et", "hu-fi-et.tzf.gz", Pin(37774766, "1a9748a89206e1dd0d34111d36e9c26e6ce81118da9258287601adcaaebca353")),
    ("tinyasr-id-ms", "id-ms.tzf.gz", Pin(31307736, "5f4dc3a9a59b4ffbac3dfcef3cbd487c1859cb3967f38c1400e7a85230ae7eac")),
    ("tinyasr-ja", "ja.tzf.gz", Pin(38764152, "a45ae9ceefd835f445129186d305162ee40a2c7603b2c8bd762e4a51cbb303d7")),
    ("tinyasr-ka-hy", "ka-hy.tzf.gz", Pin(36813389, "28977ea8f4dae34968e1bc8f717dc8c34773fdbad97e5991c4fa369e22e5d73b")),
    ("tinyasr-kk-ky", "kk-ky.tzf.gz", Pin(37766858, "9af0bc3bb49824d7c5e02a9f81118b19d5d8984af75479a8ab18e8e0ccc7bd12")),
    ("tinyasr-ko", "ko.tzf.gz", Pin(37771646, "90628502ceb88b0d06f7d47a0d01f2a2c5be7ff5df940050c8a58837396a24f0")),
    ("tinyasr-ku", "ku.tzf.gz", Pin(36787158, "142e1985f19571e75761fecd7d40d27d67f6c21090e4245cdebbb28205b08ae8")),
    ("tinyasr-lt-lv", "lt-lv.tzf.gz", Pin(36807639, "908d833e27a77289c20ff114b9567e45836d33eb7b79af037df649906b7d6991")),
    ("tinyasr-mn", "mn.tzf.gz", Pin(36715471, "4ad0c074a4996f2e7de27a96504b5967fb53dc218b1c701c7c7b34d87f50f295")),
    ("tinyasr-my", "my.tzf.gz", Pin(35838550, "d0deec7b8c745e5f66424c3b98e745d300b0c5f881372a040216dfcbdffda7ce")),
    ("tinyasr-nl-sv-no-da-is-af", "nl-sv-no-da-is-af.tzf.gz", Pin(38278216, "f3953e13b986071c11fc333ae6d9ca973fc0a67e9364fb5203e4ac7082e8d234")),
    ("tinyasr-pl-cs-sk", "pl-cs-sk.tzf.gz", Pin(31813763, "66ecf9a7b787e9dc77e8b1eb56357e38f309101ea8c531825b34961f8da891fd")),
    ("tinyasr-ro-sq", "ro-sq.tzf.gz", Pin(36809390, "3ded1e7a2330cf38ebabbf1521d90f91ab6f3c32fbf01be009910fc190546d91")),
    ("tinyasr-ta-te-kn-ml", "ta-te-kn-ml.tzf.gz", Pin(38749394, "650a602c38c3472f0edc7aed79419fa059dc1b8887dc2e49e2333503add04853")),
    ("tinyasr-tg", "tg.tzf.gz", Pin(36742394, "362f72d70df36b7c7dfeb78b440165d2c3035468dcb39eed0997aa371ebe2f69")),
    ("tinyasr-th-lo", "th-lo.tzf.gz", Pin(36804870, "0293cfe94a3a344c308365e348570427d6436f7bcc737da961d69eedc4c2b7d8")),
    ("tinyasr-tk", "tk.tzf.gz", Pin(36778359, "17c8a03f92f6a80f3d20536fea81b685b8fe801f7b2226c767cf0f27fb27c967")),
    ("tinyasr-tr-az", "tr-az.tzf.gz", Pin(31313496, "8c24de3262e4615cb0734a32be7ebf9e48eaddf60d9a9bfd4f95d16bb0691a78")),
    ("tinyasr-tt-ba", "tt-ba.tzf.gz", Pin(37754681, "3417ec872ce7cd9fff0935534a01d788d05b66d5c3e1b6c84f2b46d020442052")),
    ("tinyasr-uz", "uz.tzf.gz", Pin(34192838, "28593eb4d94907077162a508c3953913e25ee1ae7e1c49888812e86e4a955546")),
    ("tinyasr-vi", "vi.tzf.gz", Pin(36794068, "57435cb0ccc03aabd571b15fe550dcb5474f7abc75d4e7f541aaa7d5cf6d25fe")),
    ("tinyasr-yue", "yue.tzf.gz", Pin(39728127, "8e7cce5aed5c546930259bb7f0eb5073b72194c2a403775b5b30e00c32fec29e")),
    ("tinyasr-zh", "zh.tzf.gz", Pin(37248428, "533cd1ccf30fc6f4e0308dfa81f80f0323bacc51a927c1850a24e7a8e176bb59")),
];

pub(crate) struct Approval {
    #[cfg(test)]
    pub fixture: Option<(Pin, Pin, u32)>,
    pub engine_release: &'static str,
    pub unit: &'static str,
    pub os: &'static str,
    pub arch: &'static str,
    pub library: Pin,
    pub int4: Pin,
    pub silero: Pin,
}

impl Approval {
    fn compressed(&self, model: Pin) -> (Pin, Pin) {
        #[cfg(test)]
        if let Some((packed, vad, _)) = self.fixture { return (packed, vad); }
        (model, VAD)
    }
}

// Only after corresponding-source, redistribution and baseline CPU review.
pub(crate) const APPROVED: &[Approval] = &[];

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

pub(crate) fn file_reason() -> &'static str {
    if !approvals().iter().any(|a| a.unit == FILE_MODEL && a.os == std::env::consts::OS
        && a.arch == std::env::consts::ARCH)
    {
        "missing_release"
    } else if !crate::engines::tinyasr::file_contract_verified() {
        "missing_contract"
    } else {
        "unverified_route"
    }
}

#[cfg(test)]
pub(crate) fn drain_fixture(sessions: &super::Sessions) -> Result<()> {
    sessions.drain(true)
}

#[cfg(test)]
thread_local! {
    pub(crate) static TEST_APPROVALS: std::cell::Cell<&'static [Approval]> = const { std::cell::Cell::new(&[]) };
}

pub(crate) fn approvals() -> &'static [Approval] {
    #[cfg(test)]
    if let Some(pins) = TEST_APPROVALS.with(|pins| (!pins.get().is_empty()).then(|| pins.get())) {
        return pins;
    }
    APPROVED
}

pub(super) fn is_pack(unit: &str) -> bool {
    PACKS.iter().any(|p| p.0 == unit)
}

fn matches(member: &super::Member, pin: Pin) -> bool {
    pin.0 != 0 && member.bytes == pin.0 as u64 && member.sha256 == pin.1
}

pub(super) fn approval(receipt: &super::Receipt) -> Result<Option<&'static Approval>> {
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
    let mut candidates = approvals().iter().filter(|a| {
        let (packed, vad) = a.compressed(packed);
        a.unit == unit && a.os == os && a.arch == arch &&
        receipt.files.iter().any(|f| f.path == format!("models/tinyasr/{}/{lib}", a.engine_release) && matches(f, a.library)) &&
        receipt.files.iter().any(|f| f.path == format!("models/tinyasr/{model}") && matches(f, packed)) &&
        receipt.files.iter().any(|f| f.path == "models/tinyasr/silero_vad.onnx.gz" && matches(f, vad))
    });
    let selected = candidates.next().context("unapproved TinyASR CPU pack")?;
    ensure!(candidates.next().is_none(), "ambiguous TinyASR CPU pack");
    Ok(Some(selected))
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
    load(receipt, root, approved).map(drop)
}

pub(crate) fn file_approval(lease: &super::Lease, release: &str, generation: &str) -> Result<&'static Approval> {
    let receipt = &lease.receipt;
    ensure!(receipt.unit == FILE_MODEL && receipt.release == release && receipt.key == generation,
        "generation_changed");
    approval(receipt)?.context("missing_release")
}

pub(crate) fn open_file_model(lease: &super::Lease, release: &str) -> Result<crate::engines::tinyasr::Runtime> {
    let approved = file_approval(lease, release, lease.generation())?;
    ensure!(crate::engines::tinyasr::file_contract_verified(), "missing_contract");
    load(&lease.receipt, &lease.owner.root, approved)?.context("missing_contract")
}

fn load(receipt: &super::Receipt, root: &std::path::Path, approved: &Approval)
    -> Result<Option<crate::engines::tinyasr::Runtime>>
{
    let &(_, file, packed) = PACKS.iter().find(|p| p.0 == receipt.unit).context("invalid pack")?;
    let (packed, vad_pin) = approved.compressed(packed);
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
    if let Some((_, _, abi)) = approved.fixture {
        crate::engines::tinyasr::tests::probe(&receipt.key, &asr, &vad, abi).map_err(anyhow::Error::msg)?;
        return Ok(None);
    }
    // A writer permit or a job lease pins this generation while the library is open.
    unsafe {
        crate::engines::tinyasr::open_cpu(&receipt.key, Some(&receipt.key), true, &asr, &vad,
            || libloading::Library::new(library_path).map_err(|error| error.to_string()))
    }.map(Some).map_err(anyhow::Error::msg)
}
