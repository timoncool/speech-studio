use super::*;
use crate::audio::media::smoke;
use crate::components::packages::{Selection, Snapshot};
use crate::integrations::ytdlp;
use serde_json::{json, Value};
use std::{env::consts::EXE_SUFFIX, fs, path::Path};

pub(super) fn provider() -> Value {
    let mut doc: Value = serde_json::from_str(include_str!(
        "../../../../../../distribution/components-src/tools.json"
    )).unwrap();
    for field in ["proofs", "bindings", "extensions"] {
        doc.as_object_mut().unwrap().remove(field).unwrap();
    }
    doc
}

fn resolve(doc: Value, ids: &[&str]) -> anyhow::Result<Selection> {
    let snapshot = Snapshot::fixture(serde_json::from_value(doc)?);
    let requested = ids.iter().map(|id| id.to_string()).collect::<Vec<_>>();
    snapshot.resolve(Build::Cpu, &requested, &Default::default(), Default::default())
}

#[test]
fn direct_provider_resolves_the_setup_pin() {
    let selection = resolve(provider(), &["ytdlp"]).unwrap();
    let setup = speech_setup::BUNDLED_YTDLP;
    assert_eq!(selection.choices()[0].unit_id, "deno");
    assert_eq!(selection.choices()[1].version, ytdlp::PINNED_VERSION);
    assert_eq!(selection.files().len(), 2);
    for pin in selection.files() {
        let source = setup.files.iter().find(|f| f.dest_rel == pin.root.destination(&pin.path)).unwrap();
        assert_eq!(pin.bytes, source.size);
        assert_eq!(pin.sha256, source.sha256);
        assert_eq!(pin.url, source.url);
        if pin.role == "executable" {
            assert_eq!(pin.extract, Extract::None);
            assert_eq!(pin.marker_bytes(), Some(source.size));
        } else {
            assert_eq!(pin.extract, Extract::Flat);
            assert_eq!(pin.marker_bytes(), Some(pin.contents[0].bytes));
        }
    }
}

#[test]
fn signed_tool_archives_have_host_layouts_and_no_partial_pairs() {
    let doc = provider();
    let selection = resolve(doc.clone(), &["ffmpeg"]).unwrap();
    assert_eq!(selection.files().iter().map(|f| f.contents.len()).sum::<usize>(), 2);
    for file in selection.files() {
        assert_eq!(file.extract, Extract::Pick);
        assert!(file.marker_bytes().is_some());
    }
    let mut bad = doc.clone();
    let ff = bad["units"].as_array_mut().unwrap().iter_mut().find(|u| u["unit_id"] == "ffmpeg").unwrap();
    let mac = ff["releases"][0]["builds"].as_array_mut().unwrap().iter_mut().find(|b| b["os"] == "macos").unwrap();
    mac["roles"].as_array_mut().unwrap().pop();
    assert!(resolve(bad, &["ffmpeg"]).is_err());
    if !cfg!(target_os = "macos") {
        let mut bad = doc;
        let f = bad["files"].as_array_mut().unwrap().iter_mut()
            .find(|f| f["file_id"] == format!("ffmpeg-{}-archive", std::env::consts::OS)).unwrap();
        f["contents"][1]["path"] = json!(format!("other/bin/ffprobe{EXE_SUFFIX}"));
        assert!(resolve(bad, &["ffmpeg"]).is_err());
    }
}

fn archive(id: &str, path: &str, mode: &str, variant: &str, members: Value) -> Value {
    let marker = format!("{}/{}", path.rsplit_once('/').unwrap().0,
        members[0]["path"].as_str().unwrap().rsplit('/').next().unwrap());
    let label = provider()["units"][0]["label"].clone();
    json!({"format":1,"files":[{
        "file_id":id,"role":"archive","root":"tools","path":path,"marker":marker,
        "url":"https://example.org/fixture.zip","bytes":12,"sha256":"c".repeat(64),
        "extract":mode,"contents":members
    }],"units":[{"unit_id":id,"label":label,"kind":"tool","family":"tools",
        "releases":[{"release_id":"r1","version":"1","order":1,"protocol":id,"abi":"cli",
            "builds":[{"variant":variant,"os":std::env::consts::OS,"arch":std::env::consts::ARCH,
                "backend":"cpu","roles":[{"role":"archive","file_id":id}]}]}]}]})
}

#[test]
fn voxr_requires_the_published_trainer_contract() {
    use speech_setup::voxcpm_runner::{ABI, MODEL_REVISION, RUNNER};
    let id = RUNNER;
    let doc = provider();
    let unit = doc["units"].as_array().unwrap().iter().find(|unit| unit["unit_id"] == id).unwrap();
    assert_eq!(unit["kind"], "trainer");
    let release = &unit["releases"][0];
    assert_eq!(release["protocol"], "voxr-voxcpm2");
    assert_eq!(release["abi"], ABI);
    let build = &release["builds"][0];
    assert_eq!(build["variant"], "cuda13-sm89");
    assert_eq!(build["requirements"]["training"]["base_revision"], MODEL_REVISION);
    assert_eq!(build["needs"], json!([]));
    assert_eq!(build["roles"][0]["role"], "bundle");
    assert!(resolve(doc, &[id]).is_err(), "the CUDA trainer cannot run on CPU");
    for clone in ["voxcpm_clone.exe", "../voxcpm_clone.exe"] {
        let doc = archive(id, "voxcpm-runner/test/bundle.zip", "flat", "cpu", json!([
            {"role":"finetune","path":"voxcpm_finetune.exe","bytes":1,"sha256":"a".repeat(64)},
            {"role":"clone","path":clone,"bytes":2,"sha256":"b".repeat(64)}
        ]));
        if clone.starts_with("..") {
            assert!(serde_json::from_value::<speech_setup::package_catalogue::Catalogue>(doc).is_err());
        } else {
            assert!(serde_json::from_value::<speech_setup::package_catalogue::Catalogue>(doc.clone()).is_ok());
            assert!(resolve(doc, &[id]).is_err());
        }
    }
}

#[test]
#[cfg(not(target_os = "macos"))]
fn pick_requires_both_roles_and_the_local_layout() {
    let path = if cfg!(windows) { "ffmpeg/_ffmpeg.zip" } else { "ffmpeg/_ffmpeg.tar.xz" };
    let doc = archive("ffmpeg", path, "pick", "pair", json!([
        {"role":"ffmpeg","path":format!("bin/ffmpeg{EXE_SUFFIX}"),"bytes":1,"sha256":"a".repeat(64)},
        {"role":"ffprobe","path":format!("bin/ffprobe{EXE_SUFFIX}"),"bytes":2,"sha256":"b".repeat(64)}
    ]));
    let selected = resolve(doc.clone(), &["ffmpeg"]).unwrap();
    assert_eq!(selected.files()[0].marker_bytes(), Some(1));
    assert_eq!(selected.files()[0].contents.len(), 2);
    for (pointer, replacement) in [
        ("/units/0/releases/0/abi", "unknown"),
        ("/units/0/releases/0/builds/0/backend", "cuda13"),
        ("/files/0/marker", "ffmpeg/missing"),
        ("/files/0/extract", "flat"),
        ("/files/0/contents/1/role", "other"),
    ] {
        let mut bad = doc.clone();
        *bad.pointer_mut(pointer).unwrap() = json!(replacement);
        assert!(resolve(bad, &["ffmpeg"]).is_err(), "{pointer}");
    }
    let mut missing = doc;
    missing["files"][0]["contents"].as_array_mut().unwrap().pop();
    assert!(resolve(missing, &["ffmpeg"]).is_err());
}

#[test]
#[cfg(not(target_os = "macos"))]
fn independent_deno_and_downloader_pins_change_only_the_requested_part() {
    let doc = provider();
    let ids = ["deno", "ytdlp"];
    let a = resolve(doc.clone(), &ids).unwrap();
    assert!(a.same_execution(&resolve(doc.clone(), &ids).unwrap()));
    for id in ids {
        let mut changed = doc.clone();
        let unit = changed["units"].as_array_mut().unwrap().iter_mut().find(|u| u["unit_id"] == id).unwrap();
        let release = &mut unit["releases"][0];
        release["release_id"] = json!("r2");
        release["version"] = json!("2");
        let build = release["builds"].as_array().unwrap().iter().find(|b| b["os"] == std::env::consts::OS).unwrap();
        let file_id = build["roles"][0]["file_id"].clone();
        let file = changed["files"].as_array_mut().unwrap().iter_mut().find(|f| f["file_id"] == file_id).unwrap();
        file["sha256"] = json!("d".repeat(64));
        if id == "deno" {
            file["contents"][0]["sha256"] = json!("e".repeat(64));
            assert!(resolve(changed.clone(), &ids).is_err(), "dependency must name the replacement Deno release");
            let ytdlp = changed["units"].as_array_mut().unwrap().iter_mut().find(|u| u["unit_id"] == "ytdlp").unwrap();
            for build in ytdlp["releases"][0]["builds"].as_array_mut().unwrap() {
                build["needs"][0]["release_id"] = json!("r2");
            }
        }
        let b = resolve(changed, &ids).unwrap();
        assert!(!a.same_execution(&b));
        for pin in a.files() {
            let next = b.files().iter().find(|f| f.file_id == pin.file_id).unwrap();
            assert_eq!(pin.sha256 != next.sha256, pin.file_id == file_id);
        }
        assert!(a.same_execution(&resolve(doc.clone(), &ids).unwrap()));
    }
}

fn program(path: &Path, bytes: &[u8]) {
    fs::write(path, bytes).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

#[test]
fn legacy_and_unmanaged_pairs_are_not_spliced() {
    let temp = tempfile::tempdir().unwrap();
    let own = smoke::installed_pair(temp.path(), true);
    let external = temp.path().join("Внешние программы");
    fs::create_dir(&external).unwrap();
    for name in ["ffmpeg", "ffprobe"] {
        program(&external.join(format!("{name}{EXE_SUFFIX}")), b"external");
    }
    let paths = std::slice::from_ref(&external);
    assert_eq!(smoke::ffmpeg_dir(temp.path(), paths, smoke::matching_version).unwrap(), own);
    fs::remove_file(own.join(format!("ffprobe{EXE_SUFFIX}"))).unwrap();
    let selected = smoke::ffmpeg_dir(temp.path(), paths, |cmd| {
        assert_eq!(Path::new(cmd.get_program()).parent(), Some(external.as_path()));
        smoke::matching_version(cmd)
    }).unwrap();
    assert_eq!(selected, external);
    let mismatch = smoke::ffmpeg_dir(temp.path(), paths, |cmd| {
        Ok(format!("{} version other", if Path::new(cmd.get_program()).file_stem().unwrap() == "ffprobe" {
            "ffprobe"
        } else { "ffmpeg version first" }))
    }).unwrap_err();
    assert!(mismatch.contains("ffmpeg first != ffprobe other"));
    assert_eq!(fs::read(external.join(format!("ffmpeg{EXE_SUFFIX}"))).unwrap(), b"external");
}

#[test]
fn persisted_update_is_checked_even_after_same_size_corruption() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let dir = root.join("tools/yt-dlp");
    fs::create_dir_all(dir.join("update")).unwrap();
    let name = format!("yt-dlp-2099.01.01{EXE_SUFFIX}");
    let path = dir.join("update").join(&name);
    program(&path, b"good");
    let record = json!({"file":name,"version":"2099.01.01","size":4,"checked_at":ytdlp::now_s(),
        "sha256":speech_setup::sha256_file(&path, &|| false).unwrap()});
    fs::write(dir.join("update.json"), record.to_string()).unwrap();
    let selected = || ytdlp::active(root, &ytdlp::read_record(root));
    assert_eq!(selected().exe, path);
    program(&ytdlp::deno_exe(root), b"deno");
    assert!(selected().updated);
    program(&path, b"torn");
    assert_eq!(selected().exe, ytdlp::pinned_exe(root));
    assert!(selected().problem.is_some());
}
