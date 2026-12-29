use super::*;

pub(super) fn register(registry: &mut Registry) {
    let (archive, ffmpeg, ffprobe) = match std::env::consts::OS {
        "windows" => ("ffmpeg/_ffmpeg.zip", "ffmpeg.exe", "ffprobe.exe"),
        "linux" => ("ffmpeg/_ffmpeg.tar.xz", "ffmpeg", "ffprobe"),
        "macos" => {
            registry.register(Some("ffmpeg"), Kind::Tool, "tools", "ffmpeg", "cli", "pair",
                file("video", Root::Tools, "ffmpeg/_ffmpeg.zip", Extract::Pick, &[("ffmpeg", "ffmpeg")]));
            registry.host.adapters.last_mut().unwrap().files.push(
                file("probe", Root::Tools, "ffmpeg/_ffprobe.zip", Extract::Pick, &[("ffprobe", "ffprobe")]));
            return;
        }
        _ => return,
    };
    for (video, probe) in [("bin", "bin"), ("video", "probe")] {
        let program = format!("{video}/{ffmpeg}");
        let inspector = format!("{probe}/{ffprobe}");
        registry.register(Some("ffmpeg"), Kind::Tool, "tools", "ffmpeg", "cli", "pair",
            file("archive", Root::Tools, archive, Extract::Pick,
                &[(&program, "ffmpeg"), (&inspector, "ffprobe")]));
    }
}

#[cfg(all(test, target_arch = "x86_64", any(windows, target_os = "linux")))]
mod tests {
    use super::*;
    use crate::audio::media::smoke;
    use crate::components::packages::Snapshot;
    use serde_json::{json, Value};
    use speech_setup::package_catalogue as pkg;
    use std::env::consts::{EXE_SUFFIX, OS};
    use std::path::Path;

    fn fixture() -> Value {
        let path = if cfg!(windows) { "ffmpeg/_ffmpeg.zip" } else { "ffmpeg/_ffmpeg.tar.xz" };
        let source: Value = serde_json::from_str(include_str!(
            "../../../../../../distribution/components-src/tools.json"
        )).unwrap();
        let build = json!({"variant":"pair","os":OS,"arch":"x86_64","backend":"cpu",
            "roles":[{"role":"archive","file_id":"pair"}],"needs":[]});
        json!({"format":1,"files":[{
            "file_id":"pair","role":"archive","root":"tools","path":path,
            "marker":format!("ffmpeg/ffmpeg{EXE_SUFFIX}"),"extract":"pick",
            "url":"https://example.org/pair","bytes":17,"sha256":"c".repeat(64),
            "contents":[
                {"path":format!("bin/ffmpeg{EXE_SUFFIX}"),"role":"ffmpeg","bytes":3,"sha256":"a".repeat(64)},
                {"path":format!("bin/ffprobe{EXE_SUFFIX}"),"role":"ffprobe","bytes":4,"sha256":"b".repeat(64)}
            ]
        }],"units":[{"unit_id":"ffmpeg","kind":"tool","family":"tools",
            "label":source["units"][0]["label"],"releases":[
                {"release_id":"new","order":2,"version":"2","protocol":"ffmpeg","abi":"unknown","builds":[build]},
                {"release_id":"old","order":1,"version":"1","protocol":"ffmpeg","abi":"cli","builds":[build]}
            ]
        }]})
    }

    fn parse(doc: &Value) -> Result<pkg::Catalogue, pkg::Error> {
        pkg::parse(&serde_json::to_vec(doc).unwrap())
    }

    #[test]
    fn incompatible_upgrade_keeps_the_previous_pair() {
        let doc = fixture();
        let catalogue = parse(&doc).unwrap();
        let registry = Registry::new(Build::Cpu, catalogue.units());
        let ids = ["ffmpeg".to_owned()];
        let plan = catalogue.resolve(&registry.host, &ids).unwrap();
        assert_eq!(plan.units[0].release_id, "old");
        assert_eq!(plan.units[0].skipped[0].cause.code, "unsupported_abi");
        assert_eq!(plan.bytes, 17);
        assert_eq!(plan.files.len(), 1);
        let archive = plan.files[0];
        assert_eq!(archive.marker_bytes(), Some(3));
        for (member, (name, bytes)) in archive.contents.iter().zip([("ffmpeg", 3), ("ffprobe", 4)]) {
            assert_eq!(member.role, name);
            assert_eq!(member.bytes, bytes);
            assert_eq!(archive.member_path(member), format!("ffmpeg/{name}{EXE_SUFFIX}"));
        }
        let snapshot = Snapshot::fixture(catalogue);
        let resolve = |pins| snapshot.resolve(Build::Cpu, &ids, &pins, Default::default());
        let selected = resolve(Default::default()).unwrap();
        assert_eq!(selected.choices()[0].version, "1");
        assert!(selected.builds()[0].needs.is_empty());
        assert_eq!(selected.builds()[0].roles.len(), 1);
        let error = resolve([("ffmpeg".into(), "new".into())].into()).err().unwrap();
        assert!(error.to_string().contains("unsupported_abi"));
        assert!(selected.same_execution(&resolve(Default::default()).unwrap()));

        let mut changed = doc.clone();
        changed["files"][0]["contents"][1]["sha256"] = json!("d".repeat(64));
        let other = Snapshot::fixture(parse(&changed).unwrap());
        assert!(!selected.same_execution(&other.resolve(Build::Cpu, &ids,
            &Default::default(), Default::default()).unwrap()));
        changed["files"][0]["contents"][1]["path"] = json!(format!("other/ffprobe{EXE_SUFFIX}"));
        let bad = parse(&changed).unwrap();
        let pins = [("ffmpeg".into(), "old".into())].into();
        assert_eq!(bad.resolve_exact(&registry.host, &ids, &pins).unwrap_err().code, "layout_denied");
        changed["files"][0]["contents"].as_array_mut().unwrap().pop();
        assert_eq!(parse(&changed).unwrap_err().code, "bad_pick");
    }

    #[test]
    fn path_pair_is_indivisible_and_both_programs_must_run() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("Профиль 音声");
        let own = smoke::installed_pair(&root, true);
        let external = smoke::installed_pair(&temp.path().join("Мои программы"), true);
        let paths = std::slice::from_ref(&external);
        let probe = format!("ffprobe{EXE_SUFFIX}");
        std::fs::remove_file(own.join(&probe)).unwrap();
        assert_eq!(smoke::ffmpeg_dir(&root, paths, |cmd| {
            assert_eq!(Path::new(cmd.get_program()).parent(), Some(external.as_path()));
            smoke::matching_version(cmd)
        }).unwrap(), external);
        let error = smoke::ffmpeg_dir(&root, paths, |cmd| {
            if Path::new(cmd.get_program()).ends_with(&probe) {
                return Err("cancelled".into());
            }
            smoke::matching_version(cmd)
        }).unwrap_err();
        assert!(error.contains("cancelled"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for name in ["ffmpeg", "ffprobe"] {
                let path = external.join(name);
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
                assert!(smoke::ffmpeg_dir(&root, paths, |_| panic!("not executable"))
                    .unwrap_err().contains("not executable"));
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        std::fs::remove_file(external.join(format!("ffmpeg{EXE_SUFFIX}"))).unwrap();
        assert!(smoke::ffmpeg_dir(&root, paths, |_| panic!("split pair")).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn docker_checks_the_linux_setup_archive() {
        let script = include_str!("../../../../../../scripts/build-linux-docker.sh");
        let component = speech_setup::manifest().into_iter().find(|c| c.id == "ffmpeg").unwrap();
        let [archive] = component.files else { panic!("expected one Linux archive") };
        let (base, filename) = archive.url.rsplit_once('/').unwrap();
        let build = filename.strip_suffix(".tar.xz").unwrap();
        assert!(script.contains(&format!("ffmpeg_build={build}\n")));
        assert!(script.contains(&format!("{base}/$ffmpeg_build.tar.xz")));
        assert!(script.contains(&format!("{}  $archive", archive.sha256)));
        assert!(script.contains("for program in ffmpeg ffprobe; do"));
    }
}
