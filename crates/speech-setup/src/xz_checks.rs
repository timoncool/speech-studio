use super::*;
use std::fs;

const NAME: &str = "models/app/_engine.tar.xz";
const CURRENT: &str = concat!(
    "fd377a585a000004e6d6b4460200210110000000a8708e86e027ff00875d00381ac9159c739c5606",
    "1e34c2cc5027d5534d155a2e107184090a4df13c561da57084d403616460da7afbfb16b79afe5bbe",
    "aa207d9b098cfa4b0316b883188d5c46ccc3445873c09c89e696bfd399e7f75ede37d99eb8a3ce0d",
    "f7d43b64c8747d008964c8e286c65ddc866ff9dfb3412626a2f0b2baacf95f5687f5888f69e0e89d",
    "074aa5136de2000059c93ba2c6ca27980001a30180500000a60658e0b1c467fb020000000004595a",
);
const PRIOR: &str = concat!(
    "fd377a585a000004e6d6b4460200210116000000742fe5a3e027ff00875d00381ac9159c739c5606",
    "1e34c2cc5027d5538e8d93bfcb3a9a11a42f6137733f83378bff5756f463c50181334a56259684bd",
    "226b48d7fe02c1174c909ab7fc344adde81d0ea32c010dbb77e8791dc89a0cb9d1a6bdd3c16c5901",
    "91fd432730e15a9053a665c0d93aa31fb17360760e753438b5da07a3aa0a556fb9e669d812d5de2b",
    "2c851136dc000000e3baa4a3aadeb75a0001a30180500000a60658e0b1c467fb020000000004595a",
);

fn fixture(hex: &str, expected: &str) -> Vec<u8> {
    use sha2::{Digest, Sha256};
    assert_eq!(hex.len(), 400);
    let bytes: Vec<_> = (0..hex.len()).step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect();
    let hash: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(hash, expected);
    bytes
}

fn current() -> Vec<u8> {
    fixture(CURRENT, "1abb4c8cb2c7512d88f2ab03945a448a2c247f4ebb09fc94f18efdc8cd9af93e")
}

#[test]
fn xz_selects_platform_libraries_and_flattens_both_members() {
    let tmp = tempfile::tempdir().unwrap();
    let part = tmp.path().join("engine.part");
    fs::write(&part, current()).unwrap();
    let libs = tmp.path().join("libs");
    let selected = extract_archive(&part, NAME, Extract::Libs, &libs).unwrap();
    let (name, content) = if cfg!(windows) {
        ("voice.dll", "voice-local")
    } else {
        ("libvoice.so", "voice-unix")
    };
    assert_eq!(selected, [libs.join(name)]);
    assert_eq!(fs::read_dir(&libs).unwrap().count(), 1);
    assert_eq!(fs::read(&selected[0]).unwrap(), content.as_bytes());

    let flat = tmp.path().join("flat");
    let both = extract_archive(&part, NAME, Extract::Flat, &flat).unwrap();
    assert_eq!(both, [flat.join("voice.dll"), flat.join("libvoice.so")]);
    assert_eq!(fs::read(&both[0]).unwrap(), b"voice-local");
    assert_eq!(fs::read(&both[1]).unwrap(), b"voice-unix");
}

#[test]
fn xz_distinguishes_bad_downloads_from_decoder_errors_and_resumes_after_rollback() {
    let prior = fixture(PRIOR, "c5dc4f5a451f321ca00d7f1b82501f3ca8483d2bd29e29e7438cbbabc2b257bc");
    let bytes = current();
    let mut broken = bytes.clone();
    broken[0] ^= 1;
    archive_checks::check_update(NAME, &prior, &bytes, &[&bytes[..48], &broken]);
}
