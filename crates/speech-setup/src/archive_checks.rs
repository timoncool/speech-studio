use super::*;
use sha2::{Digest, Sha256};
use std::cell::Cell;
use std::fs;
use std::io::{Cursor, Write};

const ZIP: &str = "models/app/_engine.zip";
const TAR: &str = "models/app/_engine.tar.gz";
const DLL: &str = "models/app/voice.dll";
const SO: &str = "models/app/libvoice.so";

fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn pin(dest_rel: &'static str, bytes: &[u8]) -> FileSpec {
    FileSpec {
        url: "https://archive.invalid/engine",
        dest_rel,
        size: bytes.len() as u64,
        sha256: sha(bytes).leak(),
        extract: Extract::Flat,
    }
}

fn cache(roots: &Roots, spec: &FileSpec, bytes: &[u8]) {
    let part = roots.part(spec);
    fs::create_dir_all(part.parent().unwrap()).unwrap();
    fs::write(&part, bytes).unwrap();
    fs::write(done_manifest_path(&part), 0u64.to_le_bytes()).unwrap();
}

fn install(roots: &Roots, spec: &FileSpec, cancel: &dyn Fn() -> bool) -> Result<(), DlError> {
    let component = Component {
        id: spec.dest_rel,
        name: "Fixture".into(),
        purpose: "Test".into(),
        requirement: Requirement::Optional,
        delivery: Delivery::Download,
        size: spec.size,
        files: Box::leak(Box::new([spec.clone()])),
        markers: &[Marker { rel: DLL, expect: 11 }, Marker { rel: SO, expect: 10 }],
        external_url: None,
    };
    let completed = Cell::new(0);
    let result = installation::fetch_in(
        roots,
        #[cfg(all(windows, target_arch = "x86_64"))]
        roots.data.as_path(),
        &[component],
        &[spec.dest_rel.into()],
        cancel,
        &|event| assert_ne!(event["phase"], "download"),
        |_, _| panic!("unexpected neighbor lookup"),
        |selected| {
            assert_eq!(selected.len(), 1);
            assert_eq!(selected[0].id, spec.dest_rel);
            assert!(installed::archive_installed_in(roots, spec));
            completed.set(completed.get() + 1);
        },
    );
    assert_eq!(completed.get(), usize::from(result.is_ok()));
    result
}

fn check_set(roots: &Roots, spec: &FileSpec, version: &str) -> [Vec<u8>; 2] {
    assert!(installed::archive_installed_in(roots, spec));
    let local = format!("{version}-local");
    let unix = format!("{version}-unix");
    assert_eq!(fs::read(roots.target(DLL)).unwrap(), local.as_bytes());
    assert_eq!(fs::read(roots.target(SO)).unwrap(), unix.as_bytes());
    assert_eq!(fs::read(roots.models.join("active.json")).unwrap(), br#"{"voice":"prior"}"#);
    let id = sha(spec.dest_rel.as_bytes());
    let proof = roots.data.join("tools/.speech-owned").join(format!("{id}.json"));
    let records = [fs::read(roots.record(spec)).unwrap(), fs::read(proof).unwrap()];
    for (index, bytes) in records.iter().enumerate() {
        let record: Value = serde_json::from_slice(bytes).unwrap();
        assert_eq!(record["archive"], spec.dest_rel);
        assert_eq!(record["sha256"], spec.sha256);
        assert_eq!(record["digests"], json!({(DLL): sha(local.as_bytes()), (SO): sha(unix.as_bytes())}));
        if index == 0 {
            assert_eq!(record["url"], spec.url);
            assert_eq!(record["files"], json!([
                {"path": DLL, "size": 11}, {"path": SO, "size": 10}
            ]));
        }
    }
    records
}

fn check_recovery(roots: &Roots) {
    for _ in 0..2 {
        recover_installation(&roots.data, &roots.models).unwrap();
        for base in [&roots.data, &roots.models, &roots.data.join("models")] {
            let service = base.join(".speech-txn");
            if service.try_exists().unwrap() {
                for entry in fs::read_dir(service).unwrap() {
                    let entry = entry.unwrap();
                    assert_eq!(entry.file_name(), "writer.lock");
                    assert!(entry.file_type().unwrap().is_file());
                }
            }
        }
    }
}

fn check_discarded(roots: &Roots, spec: &FileSpec) {
    let part = roots.part(spec);
    assert!(!part.try_exists().unwrap());
    assert!(!done_manifest_path(&part).try_exists().unwrap());
}

pub(super) fn check_update(
    name: &'static str, prior: &[u8], current: &[u8], damaged: &[&[u8]],
) {
    let tmp = tempfile::tempdir().unwrap();
    let roots = Roots::new(&tmp.path().join("data"), &tmp.path().join("models"));
    fs::create_dir_all(roots.data.join("models")).unwrap();
    fs::create_dir_all(&roots.models).unwrap();
    fs::write(roots.models.join("active.json"), br#"{"voice":"prior"}"#).unwrap();
    let old = pin(name, prior);
    cache(&roots, &old, prior);
    install(&roots, &old, &|| false).unwrap();
    check_discarded(&roots, &old);
    let records = check_set(&roots, &old, "prior");
    let unchanged = |candidate: &FileSpec| {
        assert_eq!(check_set(&roots, &old, "prior"), records);
        check_recovery(&roots);
        assert_eq!(check_set(&roots, &old, "prior"), records);
        assert!(!installed::archive_installed_in(&roots, candidate));
    };

    let new = pin(name, current);
    for &bytes in damaged {
        cache(&roots, &new, bytes);
        let code = if bytes.len() != current.len() {
            assert_eq!(resumed_bytes(&roots.part(&new), new.size), 0);
            "size_mismatch"
        } else {
            "hash_mismatch"
        };
        assert_eq!(install(&roots, &new, &|| false).unwrap_err().code, code);
        check_discarded(&roots, &new);
        unchanged(&new);

        let broken = pin(name, bytes);
        cache(&roots, &broken, bytes);
        assert_eq!(install(&roots, &broken, &|| false).unwrap_err().code, "extract");
        unchanged(&broken);
    }

    cache(&roots, &new, current);
    let replaced = Cell::new(false);
    let error = install(&roots, &new, &|| {
        if fs::read(roots.target(DLL)).unwrap() == b"voice-local" {
            assert_eq!(fs::read(roots.target(SO)).unwrap(), b"prior-unix");
            replaced.set(true);
            return true;
        }
        false
    }).unwrap_err();
    assert!(replaced.get());
    assert_eq!(error.code, CANCELLED);
    unchanged(&new);
    let part = roots.part(&new);
    assert_eq!(fs::read(&part).unwrap(), current);
    assert_eq!(fs::read(done_manifest_path(&part)).unwrap(), 0u64.to_le_bytes());
    assert_eq!(resumed_bytes(&part, new.size), new.size);
    install(&roots, &new, &|| false).unwrap();
    check_discarded(&roots, &new);
    check_recovery(&roots);
    check_set(&roots, &new, "voice");
    assert!(!installed::archive_installed_in(&roots, &old));
}

fn archive(name: &str, version: &str, second: &str, link: Option<&str>) -> Vec<u8> {
    let files = [
        ("pkg/voice.dll", format!("{version}-local")),
        (second, format!("{version}-unix")),
    ];
    if name == ZIP {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (path, data) in files {
            zip.start_file(path, options).unwrap();
            zip.write_all(data.as_bytes()).unwrap();
        }
        if let Some(target) = link {
            zip.add_symlink("pkg/alias", target, options).unwrap();
        }
        return zip.finish().unwrap().into_inner();
    }
    assert_eq!(name, TAR);
    let gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut tar = tar::Builder::new(gzip);
    for (path, data) in files {
        let mut header = tar::Header::new_ustar();
        header.set_mode(0o644);
        header.set_size(data.len() as u64);
        // The safe path setter refuses traversal before the reader can see it.
        header.as_mut_bytes()[..path.len()].copy_from_slice(path.as_bytes());
        header.set_cksum();
        tar.append(&header, data.as_bytes()).unwrap();
    }
    if let Some(target) = link {
        let mut header = tar::Header::new_ustar();
        header.set_entry_type(tar::EntryType::Symlink);
        header.set_size(0);
        header.set_mode(0o777);
        tar.append_link(&mut header, "pkg/alias", target).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap()
}

#[test]
fn zip_and_tar_keep_paths_and_links_in_staging() {
    for name in [ZIP, TAR] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let part = root.join("fixture.part");
        fs::write(root.join("control"), b"outside").unwrap();
        for (index, (path, link, mode)) in [
            ("../escape", None, Extract::Tree),
            ("../control", None, Extract::Tree),
            ("pkg/CON.txt", None, Extract::Tree),
            ("other/VOICE.DLL", None, Extract::Flat),
            ("pkg/file", Some("../control"), Extract::Flat),
            ("pkg/file", Some("other/file"), Extract::Flat),
            ("pkg/file", Some("missing"), Extract::Flat),
            ("pkg/file", Some("alias"), Extract::Flat),
            ("pkg/file", Some("voice.dll"), Extract::Flat),
        ].into_iter().enumerate() {
            let stage = root.join(format!("stage-{index}"));
            let bytes = archive(name, "voice", path, link);
            fs::write(&part, &bytes).unwrap();
            let spec = pin(name, &bytes);
            let result = extract_archive(&part, spec.dest_rel, mode, &stage);
            if link == Some("voice.dll") {
                assert_eq!(result.unwrap().len(), 3);
                let alias = stage.join("alias");
                assert_eq!(fs::read(&alias).unwrap(), b"voice-local");
                #[cfg(unix)]
                assert_eq!(fs::read_link(alias).unwrap(), Path::new("voice.dll"));
                #[cfg(windows)]
                assert!(!alias.is_symlink());
            } else {
                assert!(result.is_err(), "{name}: {path} {link:?}");
            }
            assert_eq!(fs::read(root.join("control")).unwrap(), b"outside");
            assert!(!root.join("escape").try_exists().unwrap());
            assert_eq!(fs::read_dir(root).unwrap().count(), index + 3);
        }
    }
}

#[test]
fn deflate_zip_rolls_back_and_retries() {
    let prior = archive(ZIP, "prior", "pkg/libvoice.so", None);
    let current = archive(ZIP, "voice", "pkg/libvoice.so", None);
    let collision = archive(ZIP, "voice", "other/voice.dll", None);
    let mut corrupt = current.clone();
    let second = current.windows(4).enumerate().filter(|(_, w)| *w == b"PK\x03\x04").nth(1).unwrap().0;
    let field = |offset: usize| {
        let at = second + offset;
        u16::from_le_bytes([current[at], current[at + 1]]) as usize
    };
    assert_eq!(field(8), 8);
    let start = second + 30 + field(26) + field(28);
    // Reserved DEFLATE block type, with the central directory still intact.
    corrupt[start] |= 0b110;
    check_update(ZIP, &prior, &current, &[&current[..start + 1], &corrupt, &collision]);
}

#[test]
fn tar_gz_rolls_back_and_retries() {
    let prior = archive(TAR, "prior", "pkg/libvoice.so", None);
    let current = archive(TAR, "voice", "pkg/libvoice.so", None);
    let collision = archive(TAR, "voice", "other/voice.dll", None);
    check_update(TAR, &prior, &current, &[&current[..32], &collision]);
}
