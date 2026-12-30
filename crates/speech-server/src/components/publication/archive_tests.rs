use super::*;
use tar::EntryType;

fn stage(root: &Path, mode: Mode, entries: &[(&str, EntryType, &str)]) -> Result<FileEntry> {
    let data = b"library";
    let hash = digest(data.as_slice(), data.len() as u64)?;
    let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut builder = tar::Builder::new(encoder);
    let mut contents = Vec::new();
    for &(name, kind, link) in entries {
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o755);
        header.set_entry_type(kind);
        let bytes: &[u8] = if kind.is_file() { data } else { &[] };
        header.set_size(bytes.len() as u64);
        header.as_mut_bytes()[..name.len()].copy_from_slice(name.as_bytes());
        if !link.is_empty() {
            header.set_link_name(link)?;
        }
        header.set_cksum();
        builder.append(&header, bytes)?;
        if !kind.is_dir() {
            let path = if mode == Mode::Flat {
                name.rsplit('/').next().unwrap()
            } else {
                name.trim_start_matches("./")
            };
            contents.push(json!({"path":path, "role":format!("member-{}", contents.len()),
                "bytes":data.len(), "sha256":hash}));
        }
    }
    let bytes = builder.into_inner()?.finish()?;
    let pin = digest(bytes.as_slice(), bytes.len() as u64)?;
    std::fs::write(root.join(&pin), &bytes)?;
    Ok(serde_json::from_value(json!({
        "file_id":"server", "role":"archive", "root":"runtime", "path":"server.tar.gz",
        "url":"https://example.org/server.tar.gz", "bytes":bytes.len(), "sha256":pin,
        "extract":mode, "contents":contents
    }))?)
}

#[test]
fn local_forward_links_verify_every_alias() -> Result<()> {
    use EntryType::*;
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    for mode in [Mode::Flat, Mode::Tree, Mode::Libs] {
        let file = stage(root, mode, &[
            ("./", Directory, ""),
            ("./bundle/lib/", Directory, ""),
            ("./bundle/lib/core.so", Symlink, "core.so.1"),
            ("bundle/lib/core.so.1", Symlink, "core.so.1.2.0"),
            ("bundle/lib/copy.so", Link, "bundle/lib/core.so.1.2.0"),
            ("bundle/lib/core.so.1.2.0", Regular, ""),
        ])?;
        check_tar(&file, root)?;
        let mut bad = file.clone();
        bad.contents[0].bytes += 1;
        assert!(check_tar(&bad, root).is_err());
        let mut bad = file.clone();
        bad.contents[1].sha256 = "0".repeat(64);
        assert!(check_tar(&bad, root).is_err());
        let mut bad = file.clone();
        bad.contents[0].path = "other/core.so".into();
        assert!(check_tar(&bad, root).is_err());
        let mut bad = file.clone();
        bad.contents.remove(0);
        assert!(check_tar(&bad, root).is_err());
    }
    let file = stage(root, Mode::Pick, &[("bin/ffmpeg", Regular, ""), ("tools/ffprobe", Regular, "")])?;
    check_tar(&file, root)?;
    let file = stage(root, Mode::Flat, &[
        ("bin/libcore.dylib", Symlink, "libcore.1.dylib"),
        ("bin/libcore.1.dylib", Regular, ""),
    ])?;
    check_tar(&file, root)?;
    Ok(())
}

#[test]
fn selective_archives_only_pin_installed_files() -> Result<()> {
    use EntryType::*;
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let mut pick = stage(root, Mode::Pick, &[
        ("ffmpeg-linux/bin/ffmpeg", Regular, ""),
        ("ffmpeg-linux/bin/ffprobe", Regular, ""),
        ("ffmpeg-linux/bin/ffplay", Regular, ""),
        ("ffmpeg-linux/LICENSE", Regular, ""),
        ("ffmpeg-linux/doc/", Directory, ""),
        ("ffmpeg-linux/doc/manual/index.html", Regular, ""),
        ("ffmpeg-linux/doc/empty/", Directory, ""),
    ])?;
    assert!(check_tar(&pick, root).is_err());
    pick.contents.truncate(2);
    check_tar(&pick, root)?;
    pick.contents[0].path = "ffmpeg".into();
    check_tar(&pick, root)?;
    pick.contents.pop();
    assert!(check_tar(&pick, root).is_err());

    let mut libs = stage(root, Mode::Libs, &[
        ("cuda/lib/core.so", Regular, ""),
        ("cuda/lib/STUBS/core.so", Regular, ""),
        ("cuda/include/core.h", Regular, ""),
        ("cuda/README", Regular, ""),
    ])?;
    libs.contents.truncate(2);
    assert!(check_tar(&libs, root).is_err());
    libs.contents.truncate(1);
    check_tar(&libs, root)?;
    Ok(())
}

#[test]
fn skipped_entries_still_reserve_safe_source_names() -> Result<()> {
    use EntryType::*;
    let dir = tempfile::tempdir()?;
    for (mode, installed) in [(Mode::Pick, "bin/ffmpeg"), (Mode::Libs, "lib/core.so")] {
        for extra in [
            ("doc/../LICENSE", Regular, ""),
            ("doc/README", Regular, ""),
            ("doc/readme", Regular, ""),
            ("DOC/manual", Regular, ""),
            ("doc/README/", Directory, ""),
            ("doc/README/manual", Regular, ""),
            ("doc/pipe", Fifo, ""),
            ("doc/alias", Symlink, "README"),
        ] {
            let mut file = stage(dir.path(), mode, &[
                (installed, Regular, ""), ("doc/README", Regular, ""), extra,
            ])?;
            file.contents.truncate(1);
            assert!(check_tar(&file, dir.path()).is_err(), "{mode:?}: {extra:?}");
        }
    }
    Ok(())
}

#[test]
fn rejects_unsafe_sources_links_and_collisions() -> Result<()> {
    use EntryType::*;
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    for entries in [
        vec![("../bin/a", Regular, "")],
        vec![("/bin/a", Regular, "")],
        vec![("bin//a", Regular, "")],
        vec![("bin/a", Fifo, "")],
        vec![("bin/a", Symlink, "b"), ("bin/b", Symlink, "a")],
        vec![("bin/a", Symlink, "b"), ("other/b", Regular, "")],
        vec![("bin/a", Symlink, "../other/b"), ("other/b", Regular, "")],
        vec![("bin/a", Link, "other/b"), ("other/b", Regular, "")],
        vec![("bin/a", Regular, ""), ("BIN/b", Regular, "")],
        vec![("bin/a", Regular, ""), ("BIN", Regular, "")],
    ] {
        let file = stage(root, Mode::Flat, &entries)?;
        assert!(check_tar(&file, root).is_err(), "{entries:?}");
    }
    for duplicate in ["bin/a", "other/a", "other/A"] {
        let mut file = stage(root, Mode::Flat, &[("bin/a", Regular, ""), (duplicate, Regular, "")])?;
        file.contents.pop();
        assert!(check_tar(&file, root).is_err(), "{duplicate}");
    }
    let mut file = stage(root, Mode::Libs, &[("stubs/core.so", Regular, "")])?;
    file.contents[0].path = "core.so".into();
    assert!(check_tar(&file, root).is_err());
    Ok(())
}

#[test]
fn override_uses_build_platform_not_last_destination() -> Result<()> {
    let bytes = include_bytes!("../../../tests/fixtures/components/source-roundtrip.json");
    let mut doc: serde_json::Value = serde_json::from_slice(bytes)?;
    let mut linux = doc["packages"]["files"][3].clone();
    linux["file_id"] = json!("ort-linux");
    linux["sha256"] = json!("5".repeat(64));
    doc["packages"]["files"].as_array_mut().unwrap().push(linux);
    let builds = doc["packages"]["units"][3]["releases"][0]["builds"].as_array_mut().unwrap();
    let mut build = builds[0].clone();
    build["os"] = json!("linux");
    build["roles"][0]["file_id"] = json!("ort-linux");
    builds.push(build);

    let files: Vec<FileEntry> = serde_json::from_value(doc["packages"]["files"].clone())?;
    let mut units: Vec<Unit> = serde_json::from_value(doc["packages"]["units"].clone())?;
    let mut catalogue: Catalogue = serde_json::from_value(doc)?;
    let windows = catalogue.components["onnxruntime@windows"].clone();
    let mut linux = windows.clone();
    let ComponentOverride::Files { files: pins } = &mut linux else { bail!("expected grouped pins") };
    pins.values_mut().next().unwrap().sha256 = "5".repeat(64);
    catalogue.components.insert("onnxruntime@linux".into(), linux.clone());
    check_overrides(&catalogue, &files, &units)?;
    let build = units[3].releases[0].builds.pop().unwrap();
    assert!(check_overrides(&catalogue, &files, &units).is_err());
    units[3].releases[0].builds.push(build);
    catalogue.components.insert("onnxruntime@windows".into(), linux);
    assert!(check_overrides(&catalogue, &files, &units).is_err());
    catalogue.components.remove("onnxruntime@linux");
    units[3].releases[0].builds[1].os = "any".into();
    assert!(check_overrides(&catalogue, &files, &units).is_err());
    units[3].releases[0].builds[0].os = "macos".into();
    check_overrides(&catalogue, &files, &units)?;
    units[3].releases[0].builds[1].os = "linux".into();
    catalogue.components.remove("onnxruntime@windows");
    catalogue.components.insert("onnxruntime".into(), windows);
    assert!(check_overrides(&catalogue, &files, &units).is_err());
    units[3].releases[0].builds.pop();
    check_overrides(&catalogue, &files[..4], &units)?;
    Ok(())
}
