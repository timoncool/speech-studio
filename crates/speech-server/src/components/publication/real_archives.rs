//! Release qualification: use the publisher's exact, SHA-named artifacts, not
//! generated fixtures. No network access, writes only within a fresh tempdir.
use super::*;
use speech_setup::TransferPlan;

#[test]
#[ignore = "requires a release draft and local archive pool"]
fn host_archives_install_offline() -> Result<()> {
    let draft = PathBuf::from(std::env::var_os("SPEECH_PUBLICATION_PATH").context("missing draft")?);
    let pool = PathBuf::from(std::env::var_os("SPEECH_PUBLICATION_ARCHIVES").context("missing archive pool")?);
    let raw = read_stage(&draft)?;
    let doc = parse(&raw)?;
    candidate(&raw, &doc, Some(&pool))?;
    let packages = doc.packages.as_ref().context("missing packages")?;
    let mut checked = std::collections::BTreeSet::new();
    for build in packages.units().iter().flat_map(|u| &u.releases).flat_map(|r| &r.builds) {
        if build.os != "any" && build.os != std::env::consts::OS { continue; }
        if build.arch != "any" && build.arch != std::env::consts::ARCH { continue; }
        for role in &build.roles {
            let file = packages.files().iter().find(|f| f.file_id == role.file_id).context("missing pin")?;
            if file.extract == Mode::None || !checked.insert(&file.file_id) { continue; }
            let dir = tempfile::tempdir_in(&pool)?;
            let source = dir.path().join("source");
            let stage = dir.path().join("stage");
            std::fs::create_dir(&stage)?;
            let transport = source.join(file.root.destination(&file.path));
            std::fs::create_dir_all(transport.parent().unwrap())?;
            let payload = pool.join(&file.sha256);
            ensure!(payload.symlink_metadata()?.is_file(), "linked archive");
            ensure!(std::fs::copy(payload, &transport)? == file.bytes, "wrong archive size");
            TransferPlan::stage_offline(&source, &stage, std::slice::from_ref(file))
                .map_err(|e| anyhow::anyhow!("{}: {e:?}", file.file_id))?;
            for member in &file.contents {
                let out = stage.join(file.root.destination(&file.member_path(member)));
                let meta = out.symlink_metadata()?;
                ensure!(meta.is_file() && meta.len() == member.bytes, "not a regular member: {}", member.path);
            }
            println!("{}: {} bytes, {} members", file.file_id, file.bytes, file.contents.len());
        }
    }
    ensure!(!checked.is_empty(), "no archives for this host");
    Ok(())
}
