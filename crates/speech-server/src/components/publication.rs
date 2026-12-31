use super::*;
use sha2::{Digest, Sha256};
use speech_setup::package_catalogue::{Extract as Mode, FileEntry, Unit};
use std::io::{BufReader, Read};

mod archive_tests;
mod real_archives;
#[path = "publication/tar.rs"]
mod tar_validation;
use tar_validation::check_tar;

fn read_stage(path: &Path) -> Result<Vec<u8>> {
    let meta = path.symlink_metadata()?;
    ensure!(meta.is_file() && (1..=LIMIT as u64).contains(&meta.len()), "invalid staged file");
    let bytes = std::fs::read(path)?;
    ensure!(bytes.len() <= LIMIT, "oversized staged file");
    Ok(bytes)
}

fn digest(mut reader: impl Read, size: u64) -> Result<String> {
    let mut hash = Sha256::new();
    let mut remaining = size;
    let mut buffer = [0; 32768];
    loop {
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        remaining = remaining.checked_sub(count as u64).context("size mismatch")?;
        hash.update(&buffer[..count]);
    }
    ensure!(remaining == 0, "size mismatch");
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn check_overrides(catalogue: &Catalogue, files: &[FileEntry], units: &[Unit]) -> Result<()> {
    let mut platforms = BTreeMap::new();
    for build in units.iter().flat_map(|u| &u.releases).flat_map(|r| &r.builds) {
        for role in &build.roles {
            platforms.entry(role.file_id.as_str()).or_insert_with(std::collections::BTreeSet::new)
                .insert(build.os.as_str());
        }
    }
    let mut paths = BTreeMap::new();
    for file in files {
        if let Some(systems) = platforms.get(file.file_id.as_str()) {
            paths.entry(file.root.destination(&file.path)).or_insert_with(Vec::new).push((file, systems));
        }
    }
    for (key, entry) in &catalogue.components {
        let os = match key.split_once('@') {
            None => None,
            Some((id, os @ ("windows" | "linux" | "macos"))) if !id.is_empty() => Some(os),
            _ => bail!("invalid override platform: {key}"),
        };
        let ComponentOverride::Files { files } = entry else { bail!("ungrouped override") };
        for (path, pin) in files {
            let logical = match key.split_once('@') {
                Some((unit, platform)) => super::qwen_module_path(unit, platform, path),
                None => None,
            };
            let target = logical.unwrap_or(path);
            let mut matches = paths.get(target).with_context(|| format!("unknown override: {key} {path}"))?.iter()
                .filter(|(_, systems)| os.is_none_or(|os| systems.contains(os) || systems.contains("any")));
            let (file, _) = matches.next().context("override platform mismatch")?;
            ensure!(matches.next().is_none(), "ambiguous override: {key} {path}");
            ensure!(pin.url == file.url && pin.mirrors == file.mirrors && pin.size == file.bytes
                && pin.sha256 == file.sha256, "inconsistent override: {key} {path}");
        }
    }
    Ok(())
}

fn candidate(bytes: &[u8], envelope: &Envelope, archives: Option<&Path>) -> Result<()> {
    ensure!(!bytes.contains(&b'\r') && bytes.ends_with(b"\n"), "expected LF");
    let packages = envelope.packages.as_ref().context("missing packages")?;
    ensure!(!packages.units().is_empty(), "empty packages");
    #[derive(Deserialize)]
    struct Files {
        files: Vec<FileEntry>,
    }
    #[derive(Deserialize)]
    struct Draft {
        packages: Files,
    }
    let files = serde_json::from_slice::<Draft>(bytes)?.packages.files;
    ensure!(!files.is_empty(), "missing files");
    for file in &files {
        if matches!(file.extract, Mode::Tree | Mode::Pick) {
            ensure!(file.marker_bytes().is_some(), "missing marker");
        }
        if let Some(root) = archives {
            if file.extract != Mode::None && !file.path.ends_with(".zip") && !file.path.ends_with(".whl") {
                check_tar(file, root)?;
            }
        }
    }
    // Match normalized destinations (including the legacy Drama dotfile), not wire paths.
    check_overrides(envelope, packages.files(), packages.units())
}

fn inspect(path: &Path, phase: &str, archives: Option<&Path>) -> Result<String> {
    let bytes = read_stage(path)?;
    let signature = match phase {
        "draft" => Vec::new(),
        "previous" | "signed" => read_stage(&path.with_added_extension("sig"))?,
        _ => bail!("unknown phase"),
    };
    let envelope = if phase == "draft" {
        parse(&bytes)?
    } else {
        verify(&bytes, &signature)?
    };
    if phase != "previous" {
        candidate(&bytes, &envelope, archives)?;
    }
    Ok(format!("verified:{}:{}:{}", envelope.revision,
        digest(bytes.as_slice(), bytes.len() as u64)?,
        digest(signature.as_slice(), signature.len() as u64)?))
}

// Exact libtest entry point: the publisher requires a receipt even on a successful cargo exit.
#[test]
fn staged_pair() -> Result<()> {
    let Some(path) = std::env::var_os("SPEECH_PUBLICATION_PATH") else {
        return signed_previous();
    };
    let phase = std::env::var("SPEECH_PUBLICATION_PHASE")?;
    let archives = PathBuf::from(std::env::var_os("SPEECH_PUBLICATION_ARCHIVES").context("missing archive root")?);
    let result = inspect(Path::new(&path), &phase, (phase == "draft").then_some(archives.as_path()))?;
    println!("\n{result}");
    Ok(())
}

#[test]
fn signed_previous() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("components.json");
    let sig = path.with_added_extension("sig");
    std::fs::write(&path, BUILT_IN)?;
    std::fs::write(&sig, BUILT_IN_SIGNATURE)?;
    let sha256_hex = |bytes: &[u8]| {
        Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect::<String>()
    };
    let expected = format!("verified:3:{}:{}", sha256_hex(BUILT_IN), sha256_hex(BUILT_IN_SIGNATURE));
    assert_eq!(inspect(&path, "previous", None)?, expected);
    assert_eq!(inspect(&path, "signed", None)?, expected);
    let mut changed = BUILT_IN.to_vec();
    changed.push(b' ');
    std::fs::write(&path, changed)?;
    assert!(inspect(&path, "previous", None).is_err());
    std::fs::write(&path, BUILT_IN)?;
    std::fs::write(&sig, b"bad")?;
    assert!(inspect(&path, "previous", None).is_err());
    std::fs::write(&path, tests::TEST_JSON)?;
    std::fs::write(&sig, tests::TEST_SIGNATURE)?;
    assert!(inspect(&path, "previous", None).is_err());
    std::fs::remove_file(sig)?;
    assert!(inspect(&path, "previous", None).is_err());
    Ok(())
}

#[test]
fn candidate_requires_packages() -> Result<()> {
    let bytes = tests::TEST_JSON.as_bytes();
    let envelope = verify_with_keys(bytes, tests::TEST_SIGNATURE.as_bytes(), tests::TEST_KEYS)?;
    let error = candidate(bytes, &envelope, None).unwrap_err();
    assert_eq!(error.to_string(), "missing packages");
    Ok(())
}

#[test]
fn tar_members_match_real_bytes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let data = b"library";
    let hash = digest(data.as_slice(), data.len() as u64)?;
    let mut header = tar::Header::new_gnu();
    header.set_mode(0o644);
    header.set_size(data.len() as u64);
    let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut builder = tar::Builder::new(encoder);
    builder.append_data(&mut header, "lib/core.so", data.as_slice())?;
    let bytes = builder.into_inner()?.finish()?;
    let pin = digest(bytes.as_slice(), bytes.len() as u64)?;
    std::fs::write(dir.path().join(&pin), &bytes)?;
    let mut file: FileEntry = serde_json::from_value(json!({
        "file_id":"core", "role":"archive", "root":"runtime", "path":"core.tgz",
        "url":"https://example.org/core.tgz", "bytes":bytes.len(), "sha256":pin,
        "extract":"tree", "marker":"lib/core.so",
        "contents":[{"path":"lib/core.so","role":"library","bytes":data.len(),"sha256":hash}]
    }))?;
    check_tar(&file, dir.path())?;
    file.contents[0].sha256 = "0".repeat(64);
    assert!(check_tar(&file, dir.path()).is_err());
    file.bytes += 1;
    assert!(check_tar(&file, dir.path()).is_err());
    Ok(())
}

#[test]
fn strict_draft() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("components.json");
    let bytes = include_bytes!("../../tests/fixtures/components/source-roundtrip.json");
    let mut doc: serde_json::Value = serde_json::from_slice(bytes)?;
    let check = |value: &serde_json::Value| {
        std::fs::write(&path, format!("{value}\n")).unwrap();
        inspect(&path, "draft", None)
    };
    check(&doc)?;
    for (key, value) in [("schema", json!(2)), ("product", json!("other")), ("revision", json!(0)),
        ("packages", json!(null)), ("packages", json!({"format":2,"files":[],"units":[]}))] {
        let mut bad = doc.clone();
        bad[key] = value;
        assert!(check(&bad).is_err());
    }
    let mut bad = doc.clone();
    bad["components"]["ffmpeg@windows"]["files"]["tools/ffmpeg/_ffmpeg.zip"]["size"] = json!(99);
    assert!(check(&bad).is_err());
    doc["packages"]["units"][0]["releases"][0]["builds"][0]["roles"][0]["role"] = json!("other");
    assert!(check(&doc).is_err());
    std::fs::write(&path, vec![b' '; LIMIT + 1])?;
    assert!(inspect(&path, "draft", None).is_err());
    Ok(())
}
