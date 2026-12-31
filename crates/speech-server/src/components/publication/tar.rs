use super::*;
use std::collections::BTreeSet;

fn archive_name(raw: &str, directory: bool) -> Result<&str> {
    if directory && raw == "./" {
        return Ok("");
    }
    let name = raw.trim_start_matches("./");
    let name = if directory { name.strip_suffix('/').unwrap_or(name) } else { name };
    for part in name.split('/') {
        let upper = part.to_uppercase();
        let stem = upper.split('.').next().unwrap().trim_end();
        ensure!(!part.is_empty() && !part.ends_with(['.', ' '])
            && !part.contains(['\\', ':', '*', '?', '"', '<', '>', '|'])
            && !part.chars().any(char::is_control)
            && !matches!(upper.as_str(), ".SPEECH-TXN" | ".SPEECH-OWNED" | ".DOWNLOAD")
            && !matches!(stem, "CON" | "AUX" | "PRN" | "NUL" | "CONIN$" | "CONOUT$")
            && !((stem.starts_with("COM") || stem.starts_with("LPT"))
                && stem.chars().count() == 4 && stem.ends_with(char::is_numeric)),
            "unsafe archive path: {raw}");
    }
    Ok(name)
}

fn output(mode: Mode, name: &str) -> Option<&str> {
    let leaf = name.rsplit('/').next().unwrap();
    let lower = leaf.to_ascii_lowercase();
    match mode {
        Mode::Tree => Some(name),
        Mode::Flat => Some(leaf),
        Mode::Pick if matches!(lower.as_str(), "ffmpeg" | "ffprobe" | "ffmpeg.exe" | "ffprobe.exe") => Some(leaf),
        Mode::Libs if (lower.ends_with(".dll") || lower.ends_with(".so") || lower.contains(".so."))
            && !name.split('/').any(|p| p.eq_ignore_ascii_case("stubs")) => Some(leaf),
        _ => None,
    }
}

pub(super) fn check_tar(file: &FileEntry, root: &Path) -> Result<()> {
    let path = root.join(&file.sha256);
    ensure!(path.symlink_metadata()?.is_file(), "invalid archive");
    let mut stream = std::fs::File::open(path)?;
    ensure!(digest(&mut stream, file.bytes)? == file.sha256, "archive hash mismatch");
    std::io::Seek::rewind(&mut stream)?;
    let reader: Box<dyn Read> = if file.path.ends_with(".tar.xz") {
        Box::new(lzma_rust2::XzReader::new(BufReader::new(stream), true))
    } else {
        ensure!(file.path.ends_with(".tar.gz") || file.path.ends_with(".tgz"), "unsupported archive");
        Box::new(flate2::read::GzDecoder::new(stream))
    };
    let mut expected = BTreeMap::new();
    for member in &file.contents {
        let target = output(file.extract, &member.path).context("declared member not installed")?.to_uppercase();
        ensure!(expected.insert(target, member).is_none(), "duplicate installed path");
    }
    ensure!(!expected.is_empty(), "empty archive manifest");
    let mut archive = tar::Archive::new(reader);
    let selective = matches!(file.extract, Mode::Pick | Mode::Libs);
    let mut source_files = BTreeSet::new();
    let mut directories = BTreeSet::new();
    let mut parents = BTreeMap::new();
    let mut members = BTreeMap::new();
    let mut links = BTreeMap::new();
    for entry in archive.entries()? {
        let mut entry = entry?;
        let kind = entry.header().entry_type();
        let raw = entry.path_bytes();
        let name = archive_name(std::str::from_utf8(&raw)?, kind.is_dir())?.to_owned();
        let directory = kind.is_dir();
        let mut ancestor = if directory && selective { Some(name.as_str()) } else { name.rsplit_once('/').map(|p| p.0) };
        while let Some(parent) = ancestor {
            if let Some(previous) = parents.insert(parent.to_uppercase(), parent.to_owned()) {
                ensure!(previous == parent, "directory case conflict: {parent}");
            }
            ancestor = parent.rsplit_once('/').map(|p| p.0);
        }
        if directory {
            ensure!(entry.size() == 0 && entry.link_name_bytes().is_none(), "invalid directory");
            ensure!(directories.insert(name), "duplicate directory");
            continue;
        }
        ensure!(source_files.insert(name.to_uppercase()), "duplicate archive entry: {name}");
        let Some(target) = output(file.extract, &name) else {
            ensure!(selective && kind.is_file() && entry.link_name_bytes().is_none(), "unsupported entry: {name}");
            continue;
        };
        let member = expected.remove(&target.to_uppercase()).context("unexpected or duplicate archive member")?;
        ensure!(member.path == name || member.path == target, "archive path mismatch: {name}");
        if kind.is_file() {
            ensure!(entry.link_name_bytes().is_none() && entry.size() == member.bytes, "invalid file: {name}");
            entry.header().mode()?;
            ensure!(digest(&mut entry, member.bytes)? == member.sha256, "archive member mismatch: {name}");
        } else {
            ensure!((kind.is_symlink() || kind.is_hard_link()) && entry.size() == 0, "unsupported entry: {name}");
            let raw = entry.link_name_bytes().context("missing link target")?;
            let link = archive_name(std::str::from_utf8(&raw)?, false)?;
            let parent = name.rsplit_once('/').map(|(dir, _)| dir);
            let sibling = match link.rsplit_once('/') {
                Some((dir, _)) if kind.is_hard_link() && Some(dir) == parent => link.to_owned(),
                Some(_) => bail!("non-local archive link: {name}"),
                None => match parent {
                    Some(dir) => format!("{dir}/{link}"),
                    None => link.to_owned(),
                },
            };
            links.insert(name.clone(), sibling);
        }
        members.insert(name, member);
    }
    // Only this exact Flat archive projects five LC_ID_DYLIB aliases. The
    // transfer writes them from the same bytes, not from a second archive path.
    if speech_setup::is_macos_bsr_archive(&file.sha256, file.bytes, &file.root.destination(&file.path)) {
        ensure!(file.extract == Mode::Flat && file.role == "archive"
            && file.marker.as_deref() == Some("bsroformer-cpu/bs_roformer-cli")
            && members.len() == 6 && links.is_empty()
            && members.get("bs_roformer-cli").is_some_and(|m| m.role == "program"),
            "unexpected macOS BS-Roformer layout");
        for &(source, alias) in speech_setup::BSR_MACOS_DYLIBS {
            let original = members.get(source).context("missing BS-Roformer dylib")?;
            let projection = expected.remove(&alias.to_uppercase()).context("missing BS-Roformer alias")?;
            ensure!(original.path == source && original.role == source
                && projection.path == alias && projection.role == alias
                && projection.bytes == original.bytes && projection.sha256 == original.sha256,
                "BS-Roformer alias mismatch: {alias}");
        }
    }
    ensure!(expected.is_empty(), "missing archive member");
    for dir in directories {
        ensure!(dir.is_empty() || parents.get(&dir.to_uppercase()) == Some(&dir), "unexpected directory: {dir}");
    }
    for name in source_files {
        ensure!(!parents.contains_key(&name), "file/directory conflict: {name}");
    }
    // Each edge must preserve the verified pin; removing visited edges bounds work for shared tails.
    while let Some((name, mut target)) = links.pop_first() {
        let alias = members[&name];
        let mut visited = BTreeSet::from([name]);
        loop {
            let member = members.get(&target).context("missing local link target")?;
            ensure!(alias.bytes == member.bytes && alias.sha256 == member.sha256, "link pin mismatch: {target}");
            let next = links.remove(&target);
            ensure!(visited.insert(target), "cyclic archive link");
            let Some(next) = next else { break };
            target = next;
        }
    }
    let mut reader = archive.into_inner();
    let mut buffer = [0; 32768];
    loop {
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        ensure!(buffer[..count].iter().all(|&byte| byte == 0), "data after TAR end");
    }
    Ok(())
}

#[test]
#[ignore = "SPEECH_TEST_BSR_MACOS_ARCHIVE: SHA-named official v0.1.0 arm64 tar.xz"]
fn macos_bsroformer_publication_verifies_every_projected_pin() -> Result<()> {
    let path = PathBuf::from(std::env::var_os("SPEECH_TEST_BSR_MACOS_ARCHIVE").context("missing archive")?);
    let root = path.parent().context("missing archive pool")?;
    let doc: serde_json::Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"), "/../../distribution/components-src/runtime.json"
    )))?;
    let file: FileEntry = serde_json::from_value(doc["files"].as_array().unwrap().iter()
        .find(|f| f["file_id"] == "bsroformer-engine-cpu-macos").unwrap().clone())?;
    ensure!(root.join(&file.sha256) == path, "wrong archive name");
    check_tar(&file, root)?;
    for &(source, alias) in speech_setup::BSR_MACOS_DYLIBS {
        for name in [source, alias] {
            let index = file.contents.iter().position(|m| m.path == name).unwrap();
            let mut bad = file.clone();
            bad.contents[index].sha256 = "0".repeat(64);
            assert!(check_tar(&bad, root).is_err());
            let mut bad = file.clone();
            bad.contents[index].bytes += 1;
            assert!(check_tar(&bad, root).is_err());
            let mut bad = file.clone();
            bad.contents[index].path = "other.dylib".into();
            assert!(check_tar(&bad, root).is_err());
            let mut bad = file.clone();
            bad.contents.remove(index);
            assert!(check_tar(&bad, root).is_err());
        }
    }
    let mut other = file.clone();
    other.path = "other/_engine.tar.xz".into();
    assert!(check_tar(&other, root).is_err());
    Ok(())
}
