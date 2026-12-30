use super::*;

pub(super) fn register(registry: &mut Registry) {
    let (program, runtime) = match (registry.host.os.as_str(), registry.host.arch.as_str()) {
        ("windows", "x86_64") => ("yt-dlp/yt-dlp.exe", "deno.exe"),
        ("linux", "x86_64") | ("macos", "aarch64") => ("yt-dlp/yt-dlp", "deno"),
        _ => return,
    };
    registry.register(Some(crate::integrations::ytdlp::COMPONENT), Kind::Tool, "tools", "yt-dlp", "cli", "cpu",
        file("executable", Root::Tools, program, Extract::None, &[]));
    registry.register(Some("deno"), Kind::Tool, "tools", "deno", "cli", "cpu",
        file("archive", Root::Tools, "yt-dlp/_deno.zip", Extract::Flat, &[(runtime, "deno")]));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{component_sessions::{Action, Request, Sessions}, Downloads};
    use crate::components::packages::Snapshot;
    use crate::integrations::ytdlp;
    use serde_json::{json, Value};
    use sha2::{Digest, Sha256};
    use speech_setup::package_catalogue as pkg;
    use std::{env::consts::{ARCH, EXE_SUFFIX, OS}, fs};

    fn source() -> Value {
        let source: Value = serde_json::from_str(include_str!(
            "../../../../../../distribution/components-src/tools.json"
        )).unwrap();
        json!({"format":source["format"], "files":source["files"], "units":source["units"]})
    }

    fn target(os: &str, arch: &str) -> Host {
        let mut registry = Registry {
            host: Host {
                os: os.into(), arch: arch.into(), backend: "cpu".into(), variants: Default::default(),
                features: Default::default(), driver: None, libc: Some(vec![2, 35]), adapters: Vec::new(),
            },
            owners: Vec::new(),
        };
        register(&mut registry);
        registry.host
    }

    #[test]
    fn provider_advertises_only_the_verified_pair() {
        let doc = pkg::parse(&serde_json::to_vec(&source()).unwrap()).unwrap();
        let ids = ["ytdlp".into()];
        for (os, arch) in [("windows", "x86_64"), ("linux", "x86_64"), ("macos", "aarch64")] {
            let host = target(os, arch);
            let result = doc.resolve(&host, &ids);
            let plan = result.unwrap();
            assert_eq!(plan.units[0].unit_id, "deno");
            assert_eq!(plan.units[0].release_id, "v2.9.10");
            assert_eq!(plan.units[1].version, ytdlp::PINNED_VERSION);
            assert!(plan.units.iter().all(|unit| unit.build.os == os));
            assert_eq!(plan.files.len(), 2);
            let program = plan.files.iter().find(|f| f.role == "executable").unwrap();
            assert_eq!(program.marker_bytes(), Some(program.bytes));
            let deno = plan.files.iter().find(|f| f.role == "archive").unwrap();
            assert_eq!(deno.contents.len(), 1);
            assert_eq!(deno.marker_bytes(), Some(deno.contents[0].bytes));
            assert_eq!(plan.bytes, deno.bytes + program.bytes);
            let requested = [("ytdlp".into(), "2026.12.06".into())].into();
            assert_eq!(doc.resolve_exact(&host, &ids, &requested).unwrap_err().code, "missing_release");
        }
    }

    fn pair(os: &str, arch: &str) -> Value {
        let mut doc = source();
        doc["units"].as_array_mut().unwrap().retain(|u| u["unit_id"] == "ytdlp");
        let suffix = if os == "windows" { ".exe" } else { "" };
        let program = format!("yt-dlp/yt-dlp{suffix}");
        let digest = |bytes: &[u8]| Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect::<String>();
        doc["files"] = json!([
            {"file_id":"program","role":"executable","root":"tools","path":program,"marker":program,
             "url":"https://example.org/program","bytes":4,"sha256":digest(b"tool"),"extract":"none"},
            {"file_id":"runtime","role":"archive","root":"tools","path":"yt-dlp/_deno.zip",
             "url":"https://example.org/runtime.zip","bytes":42,"sha256":digest(&[0; 42]),
             "extract":"flat","marker":format!("yt-dlp/deno{suffix}"),
             "contents":[{"path":format!("deno{suffix}"),"role":"deno","bytes":4,"sha256":digest(b"deno")}]}
        ]);
        let build = json!({"os":os,"arch":arch,"backend":"cpu","variant":"cpu",
            "roles":[{"role":"executable","file_id":"program"}]});
        let mut paired = build.clone();
        paired["needs"] = json!([{"unit_id":"deno","release_id":"runtime","abi":"cli"}]);
        doc["units"][0]["releases"] = json!([
            {"release_id":"single","version":"1","order":1,"protocol":"yt-dlp","abi":"cli","builds":[build]},
            {"release_id":"paired","version":"2","order":2,"protocol":"yt-dlp","abi":"cli","builds":[paired]}
        ]);
        let mut runtime = doc["units"][0].clone();
        runtime["unit_id"] = json!("deno");
        runtime["releases"] = json!([{"release_id":"runtime","version":"1","order":1,
            "protocol":"deno","abi":"cli","builds":[{"os":os,"arch":arch,"backend":"cpu","variant":"cpu",
            "roles":[{"role":"archive","file_id":"runtime"}]}]}]);
        doc["units"].as_array_mut().unwrap().push(runtime);
        doc
    }

    #[test]
    fn candidate_containers_without_member_proofs_are_rejected() {
        for (os, arch, asset, bytes, sha, triple, zip_bytes, zip_sha, total) in [
            ("windows", "x86_64", "yt-dlp.exe", 23676803,
             "4ecf269cf8d492df9a1e5c8b52658a2b531bb18cb7739045229707fa3d8c76b6",
             "x86_64-pc-windows-msvc", 44231544,
             "a450f28de01bcad49005eb4a1963883e871c19a0a1f642292882e5d079f3482d", 67908347),
            ("linux", "x86_64", "yt-dlp_linux", 41443808,
             "57fb976d662123be366065e364f0f4a8924007c2988c7b1ca3b309201333cc7a",
             "x86_64-unknown-linux-gnu", 43006120,
             "8ce63c0f2940d01c56d01c24669876398f2308ace98791f0648e882e09cb2b63", 84449928),
            ("macos", "aarch64", "yt-dlp_macos", 37929376,
             "1f5896e8d8f6a29c97ce1b9831923284cbe852d086a52b9d7286065e5bbed619",
             "aarch64-apple-darwin", 39611127,
             "ca251cc3a3e5372d6e3e45fe897f618b85b810996d23397d5c07c2581e7d0b85", 77540503),
        ] {
            let mut doc = pair(os, arch);
            doc["units"][0]["releases"].as_array_mut().unwrap().remove(0);
            let release = &mut doc["units"][0]["releases"][0];
            release["release_id"] = json!("2026.12.12");
            release["version"] = json!("2026.12.12");
            release["builds"][0]["needs"][0]["release_id"] = json!("v2.9.10");
            doc["units"][1]["releases"][0]["release_id"] = json!("v2.9.10");
            doc["units"][1]["releases"][0]["version"] = json!("2.9.10");
            let program = &mut doc["files"][0];
            program["url"] = json!(format!("https://github.com/yt-dlp/yt-dlp/releases/download/2026.12.12/{asset}"));
            program["bytes"] = json!(bytes);
            program["sha256"] = json!(sha);
            let archive = &mut doc["files"][1];
            archive["url"] = json!(format!("https://github.com/denoland/deno/releases/download/v2.9.10/deno-{triple}.zip"));
            archive["bytes"] = json!(zip_bytes);
            archive["sha256"] = json!(zip_sha);
            archive["contents"] = json!([]);
            assert_eq!(pkg::parse(&serde_json::to_vec(&doc).unwrap()).unwrap_err().code, "missing_contents");
            let direct: pkg::FileEntry = serde_json::from_value(doc["files"][0].clone()).unwrap();
            let zip: pkg::FileEntry = serde_json::from_value(doc["files"][1].clone()).unwrap();
            assert_eq!(zip.marker_bytes(), None);
            assert_eq!(direct.marker_bytes().unwrap() + zip.bytes, total);
        }
    }

    #[test]
    fn exact_dependency_and_layout_follow_the_target() {
        for (os, arch) in [("windows", "x86_64"), ("linux", "x86_64"), ("macos", "aarch64")] {
            let doc = pair(os, arch);
            let host = target(os, arch);
            let catalogue = pkg::parse(&serde_json::to_vec(&doc).unwrap()).unwrap();
            let ids = ["ytdlp".into()];
            let plan = catalogue.resolve(&host, &ids).unwrap();
            assert_eq!(plan.units[0].unit_id, "deno");
            assert!(plan.units[0].pinned);
            assert_eq!(plan.units[1].release_id, "paired");
            assert_eq!(plan.bytes, 46);
            assert_eq!(plan.files[1].marker_bytes(), Some(4));
            let mut bad_marker = doc.clone();
            bad_marker["files"][1]["marker"] = json!("yt-dlp/_deno.zip");
            assert_eq!(pkg::parse(&serde_json::to_vec(&bad_marker).unwrap()).unwrap_err().code, "bad_marker");
            for (pointer, replacement, cause) in [
                ("/files/1/contents/0/path", if os == "windows" { "bin/deno.exe" } else { "bin/deno" }, "layout_denied"),
                ("/units/1/releases/0/protocol", "other", "unsupported_protocol"),
                ("/units/1/releases/0/abi", "other", "dependency_abi"),
                ("/units/1/releases/0/builds/0/backend", "cuda13", "backend_unavailable"),
                ("/units/1/releases/0/builds/0/variant", "other", "variant_unavailable"),
                ("/units/1/releases/0/builds/0/arch", "other", "arch_unavailable"),
            ] {
                let mut invalid = doc.clone();
                *invalid.pointer_mut(pointer).unwrap() = json!(replacement);
                let catalogue = pkg::parse(&serde_json::to_vec(&invalid).unwrap()).unwrap();
                let fallback = catalogue.resolve(&host, &ids).unwrap();
                assert_eq!(fallback.units[0].release_id, "single");
                assert_eq!(fallback.units[0].skipped[0].cause.code, cause);
                assert_eq!(fallback.bytes, 4);
            }
        }
        assert!(target("macos", "x86_64").adapters.is_empty());
    }

    #[test]
    fn offline_pair_is_atomic_and_switch_waits_for_the_running_generation() {
        let studio = tempfile::tempdir().unwrap();
        let root = studio.path();
        let media = tempfile::tempdir().unwrap();
        let downloads = Downloads::open(root);
        let sessions = Sessions::open(root);
        let catalogue = pkg::parse(&serde_json::to_vec(&pair(OS, ARCH)).unwrap()).unwrap();
        sessions.set_fixture(Snapshot::fixture(catalogue));
        let prepare = |release: &str, action| sessions.prepare(Request {
            unit_id: ytdlp::COMPONENT.into(), release_id: release.into(), variant: "cpu".into(),
            digest: sessions.catalogue().digest(), action, offline: true,
        }).unwrap();
        let program = ytdlp::pinned_exe(media.path());
        let runtime = ytdlp::deno_exe(media.path());
        fs::create_dir_all(program.parent().unwrap()).unwrap();
        fs::write(&program, b"tool").unwrap();
        let old = prepare("single", Action::Update);
        old.import_from_dir(media.path()).unwrap();
        let next = prepare("paired", Action::Update);
        let status = || serde_json::to_value(next.status().unwrap()).unwrap();
        assert_eq!(status()["selected"], old.generation());
        assert_eq!(status()["verified"], false);
        assert_eq!(next.execute(&downloads).err().unwrap().to_string(), "offline_missing");
        assert!(downloads.snapshot().unwrap().queue.items.is_empty());
        let transfer = next.transfer().unwrap();
        let pins = next.selection().files();
        let program_size = pins.iter().find(|p| p.file_id == "program").unwrap().bytes;
        let archive_size = pins.iter().find(|p| p.file_id == "runtime").unwrap().bytes;
        assert_eq!(next.local_bytes().unwrap(), program_size);
        assert_eq!(transfer.bytes(), archive_size);
        assert_eq!(transfer.pins().len(), 1);
        let archive = transfer.components().iter().find(|c| c.id == "deno").unwrap();
        assert_eq!(archive.markers[0].expect, 4);
        assert!(archive.markers[0].rel.ends_with(&format!("/tools/yt-dlp/deno{EXE_SUFFIX}")));

        let running = sessions.pin().unwrap();
        let lease = running.acquire("ytdlp").unwrap();
        assert!(crate::model_storage::reserve(root).is_err());
        let relative = format!("tools/yt-dlp/yt-dlp{EXE_SUFFIX}");
        let previous = lease.lookup(&relative).unwrap();
        assert_ne!(previous, ytdlp::pinned_exe(root));
        assert_eq!(fs::read(&previous).unwrap(), b"tool");
        let reused = [(relative.clone(), previous.clone())].into();
        let missing = next.selection().staged_missing(root, &root.join("models"), next.generation(), &reused).unwrap();
        assert_eq!(missing.bytes(), archive_size);
        assert_eq!(missing.pins().len(), 1);
        assert_eq!(missing.pins()[0].extract, speech_setup::Extract::Flat);

        assert!(next.import_from_dir(media.path()).is_err());
        fs::write(&runtime, b"deno").unwrap();
        fs::write(&program, b"torn").unwrap();
        assert!(next.import_from_dir(media.path()).is_err());
        fs::write(&program, b"tool").unwrap();
        fs::write(&runtime, b"torn").unwrap();
        assert!(next.import_from_dir(media.path()).is_err());
        assert_eq!(status()["selected"], old.generation());
        assert_eq!(status()["verified"], false);
        fs::write(&runtime, b"deno").unwrap();
        next.import_from_dir(media.path()).unwrap();
        assert_eq!(status()["verified"], true);
        assert_eq!(status()["pending"], next.generation());
        assert_eq!(status()["selected"], old.generation());
        lease.confirm(old.generation(), true).unwrap();
        drop(lease);
        drop(running);
        assert!(crate::model_storage::reserve(root).is_ok());
        assert_eq!(status()["selected"], next.generation());
        {
            let selected = sessions.pin().unwrap();
            let pair = selected.acquire("ytdlp").unwrap();
            assert_ne!(pair.lookup(&relative).unwrap(), previous);
            let deno = pair.lookup(&format!("tools/yt-dlp/deno{EXE_SUFFIX}")).unwrap();
            assert_eq!(fs::read(deno).unwrap(), b"deno");
        }
        prepare("paired", Action::Hold).execute(&downloads).unwrap();
        assert!(prepare("single", Action::Update).execute(&downloads).is_err());
        assert_eq!(status()["held"], true);
        assert_eq!(status()["selected"], next.generation());
        prepare("paired", Action::Unhold).execute(&downloads).unwrap();
        prepare("single", Action::Rollback).execute(&downloads).unwrap();
        assert_eq!(status()["selected"], old.generation());
        assert!(!ytdlp::pinned_exe(root).exists());
        assert!(downloads.snapshot().unwrap().queue.items.is_empty());
    }

    #[test]
    fn persisted_update_survives_relocation_and_rechecks_same_size_damage() {
        let studio = tempfile::tempdir().unwrap();
        let initial = studio.path().join("initial");
        let dir = initial.join("tools/yt-dlp");
        fs::create_dir_all(dir.join("update")).unwrap();
        let current = ytdlp::active(&initial, &ytdlp::read_record(&initial));
        assert_eq!(current.version, ytdlp::pinned_version());
        assert!(!current.updated);
        let name = format!("yt-dlp-2099.01.01{EXE_SUFFIX}");
        let path = dir.join("update").join(&name);
        fs::write(&path, b"good").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let record = json!({"file":name,"version":"2099.01.01","size":4,"checked_at":1,
            "latest":"2099.02.01","sha256":speech_setup::sha256_file(&path, &|| false).unwrap()});
        fs::write(dir.join("update.json"), record.to_string()).unwrap();
        let moved = studio.path().join("new location");
        fs::rename(&initial, &moved).unwrap();
        let active = || ytdlp::active(&moved, &ytdlp::read_record(&moved));
        let updated = active();
        assert!(updated.updated);
        assert_eq!(updated.version, "2099.01.01");
        assert_eq!(updated.exe, moved.join("tools/yt-dlp/update").join(name));
        fs::write(&updated.exe, b"torn").unwrap();
        let broken = active();
        assert!(broken.problem.is_some());
        assert_eq!(broken.exe, ytdlp::pinned_exe(&moved));
        assert_eq!(broken.version, ytdlp::pinned_version());
        fs::write(&updated.exe, b"good").unwrap();
        assert!(active().updated);
    }
}
