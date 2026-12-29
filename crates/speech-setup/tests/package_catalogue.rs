use speech_setup::package_catalogue::*;
use serde_json::{Value, json};

const MINIMAL: &str = r#"{"format":1,"files":[{"file_id":"m","role":"w","root":"models","path":"m/a","url":"https://example.org/a","bytes":1,"sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","extract":"none"}],"units":[{"unit_id":"m","kind":"model","family":"f","label":{"en":"M","ru":"М","zh":"模","es":"M","pt":"M","fr":"M"},"releases":[{"release_id":"2","version":"2","order":2,"protocol":"p","abi":"a","builds":[{"variant":"v","os":"any","arch":"any","backend":"any","roles":[{"role":"w","file_id":"m"}]}]}]}]}"#;

fn document() -> Value {
    serde_json::from_str(MINIMAL).unwrap()
}

fn catalogue(doc: &Value) -> Catalogue {
    parse(&serde_json::to_vec(doc).unwrap()).unwrap()
}

fn adapter(kind: Kind, root: Root) -> Adapter {
    Adapter {
        kind, family: "f".into(), protocol: "p".into(), abi: "a".into(), variant: "v".into(),
        training: None,
        files: vec![FileRule {
            role: "w".into(), root, path: "{unit_id}/a".into(), extract: Extract::None,
            members: Default::default(),
        }],
    }
}

fn host(os: &str, arch: &str, backend: &str) -> Host {
    Host {
        os: os.into(), arch: arch.into(), backend: backend.into(),
        variants: Default::default(), features: ["avx2".into()].into(),
        driver: Some(vec![12, 10]), libc: Some(vec![2, 31]),
        adapters: vec![
            adapter(Kind::Model, Root::Models),
            adapter(Kind::Runtime, Root::Runtime),
            adapter(Kind::Engine, Root::Tools),
        ],
    }
}

fn cpu() -> Host {
    host("windows", "x86_64", "cpu")
}

fn native(os: &str, arch: &str, backend: &str) -> Value {
    let mut doc = document();
    doc["units"][0]["kind"] = json!("engine");
    doc["files"][0]["root"] = json!("tools");
    let build = &mut doc["units"][0]["releases"][0]["builds"][0];
    build["os"] = json!(os);
    build["arch"] = json!(arch);
    build["backend"] = json!(backend);
    doc
}

fn newer(unit: &mut Value) -> &mut Value {
    let releases = unit["releases"].as_array_mut().unwrap();
    let mut release = releases[0].clone();
    release["release_id"] = json!("10");
    release["order"] = json!(10);
    release["version"] = json!("10");
    releases.push(release);
    &mut releases[1]
}

fn denied(doc: &Value, host: &Host, code: &str) {
    let error = catalogue(doc).resolve(host, &["m".into()]).unwrap_err();
    assert_eq!(error.code, code, "{error}");
}

fn invalid(doc: &Value, code: &str) {
    let error = parse(&serde_json::to_vec(doc).unwrap()).unwrap_err();
    assert_eq!(error.code, code, "{doc}");
}

#[test]
fn packages_only_roundtrip_new_model_and_mirror_identity() {
    let initial = parse(MINIMAL.as_bytes()).unwrap();
    assert_eq!(initial, parse(&serde_json::to_vec(&initial).unwrap()).unwrap());
    let plan = initial.resolve(&cpu(), &["m".into()]).unwrap();
    let mut doc = document();
    doc["files"][0]["url"] = json!("https://example.net/other");
    doc["files"][0]["mirrors"] = json!(["https://example.org/a"]);
    let moved = catalogue(&doc);
    assert!(plan.same_execution(&moved.resolve(&cpu(), &["m".into()]).unwrap()));
    doc["files"][0]["sha256"] = json!("d".repeat(64));
    assert!(!plan.same_execution(&catalogue(&doc).resolve(&cpu(), &["m".into()]).unwrap()));
    doc["units"][0]["unit_id"] = json!("new-model");
    doc["files"][0]["path"] = json!("new-model/a");
    let mac = host("macos", "aarch64", "metal");
    assert_eq!(catalogue(&doc).resolve(&mac, &["new-model".into()]).unwrap().bytes, 1);
    invalid(&json!({"schema":1, "packages":doc}), "bad_document");
    assert_eq!(parse(b"{").unwrap_err().code, "bad_document");
}

#[test]
fn each_backend_keeps_its_newest_compatible_release() {
    let mut doc = native("windows", "x86_64", "cpu");
    let builds = doc["units"][0]["releases"][0]["builds"].as_array_mut().unwrap();
    let mut platforms = vec![("macos", "aarch64", "metal")];
    for os in ["windows", "linux"] {
        for backend in ["cpu", "vulkan", "cuda12", "cuda13"] {
            platforms.push((os, "x86_64", backend));
        }
    }
    *builds = platforms.iter().map(|(os, arch, backend)| {
        native(os, arch, backend)["units"][0]["releases"][0]["builds"][0].clone()
    }).collect();
    let latest = newer(&mut doc["units"][0]);
    latest["builds"].as_array_mut().unwrap().retain(|b| b["backend"] == "cuda13");
    let parsed = catalogue(&doc);
    for (os, arch, backend) in platforms {
        let plan = parsed.resolve(&host(os, arch, backend), &["m".into()]).unwrap();
        let chosen = &plan.units[0];
        assert_eq!(chosen.build.backend, backend);
        assert_eq!(chosen.build.os, os);
        assert_eq!(chosen.build.arch, arch);
        assert_eq!(chosen.release_id, if backend == "cuda13" { "10" } else { "2" });
    }
    denied(&doc, &host("linux", "aarch64", "cpu"), "arch_unavailable");
    denied(&doc, &host("windows", "x86_64", "metal"), "backend_unavailable");
    denied(&native("linux", "x86_64", "cpu"), &cpu(), "os_unavailable");
    let mut user = cpu();
    user.variants.insert("m".into(), "other".into());
    denied(&native("windows", "x86_64", "cpu"), &user, "variant_unavailable");
}

#[test]
fn compatibility_failures_are_explained_and_do_not_erase_older_builds() {
    for (field, value, code) in [
        ("withdrawn", json!(true), "withdrawn"),
        ("abi", json!("future"), "unsupported_abi"),
        ("protocol", json!("next"), "unsupported_protocol"),
    ] {
        let mut doc = document();
        newer(&mut doc["units"][0])[field] = value;
        let parsed = catalogue(&doc);
        let plan = parsed.resolve(&cpu(), &["m".into()]).unwrap();
        assert_eq!(plan.units[0].release_id, "2");
        assert_eq!(plan.units[0].skipped[0].release_id, "10");
        assert_eq!(plan.units[0].skipped[0].cause.code, code);
        doc["units"][0]["releases"].as_array_mut().unwrap().remove(0);
        denied(&doc, &cpu(), code);
    }
    for (requirements, code) in [
        (json!({"min_driver":[12,11]}), "driver_required"),
        (json!({"min_libc":[2,31,1]}), "libc_required"),
        (json!({"features":["avx512"]}), "missing_feature"),
    ] {
        let mut doc = native("linux", "x86_64", "cuda13");
        newer(&mut doc["units"][0])["builds"][0]["requirements"] = requirements;
        let linux = host("linux", "x86_64", "cuda13");
        let parsed = catalogue(&doc);
        let plan = parsed.resolve(&linux, &["m".into()]).unwrap();
        assert_eq!(plan.units[0].skipped[0].cause.code, code);
        doc["units"][0]["releases"][1]["builds"][0]["requirements"] =
            json!({"features":["avx2"],"min_driver":[12,9],"min_libc":[2,31,0]});
        assert_eq!(catalogue(&doc).resolve(&linux, &["m".into()]).unwrap().units[0].release_id, "10");
    }
}

fn need(id: &str) -> Value {
    json!({"unit_id":id,"release_id":"2","abi":"a"})
}

fn shared_runtime() -> Value {
    let mut doc = document();
    let mut runtime = native("windows", "x86_64", "cpu");
    runtime["units"][0]["kind"] = json!("runtime");
    runtime["files"][0]["root"] = json!("runtime");
    runtime["files"][0]["bytes"] = json!(4);
    runtime["files"][0]["sha256"] = json!("b".repeat(64));
    let mut other = document();
    other["files"][0]["sha256"] = json!("c".repeat(64));
    doc["units"][0]["releases"][0]["builds"][0]["needs"] = json!([need("rt")]);
    other["units"][0]["releases"][0]["builds"][0]["needs"] = json!([need("rt")]);
    for (id, mut part) in [("n", other), ("rt", runtime)] {
        part["files"][0]["file_id"] = json!(id);
        part["files"][0]["path"] = json!(format!("{id}/a"));
        part["units"][0]["unit_id"] = json!(id);
        part["units"][0]["releases"][0]["builds"][0]["roles"][0]["file_id"] = json!(id);
        doc["files"].as_array_mut().unwrap().push(part["files"][0].take());
        doc["units"].as_array_mut().unwrap().push(part["units"][0].take());
    }
    doc
}

#[test]
fn shared_runtime_once_and_stable_across_permutations() {
    let mut doc = shared_runtime();
    newer(&mut doc["units"][2]);
    let parsed = catalogue(&doc);
    let plan = parsed.resolve(&cpu(), &["n".into(), "m".into(), "n".into()]).unwrap();
    assert_eq!(plan.bytes, 6);
    assert_eq!(plan.files.len(), 3);
    assert_eq!(plan.units.iter().map(|u| u.unit_id).collect::<Vec<_>>(), ["rt", "m", "n"]);
    assert!(plan.units[0].pinned);
    assert_eq!(plan.units[0].release_id, "2");
    doc["units"][2]["releases"].as_array_mut().unwrap().reverse();
    doc["units"].as_array_mut().unwrap().reverse();
    doc["files"].as_array_mut().unwrap().reverse();
    assert_eq!(plan, catalogue(&doc).resolve(&cpu(), &["m".into(), "n".into()]).unwrap());
}

#[test]
fn transitive_and_optional_edges_and_cycle() {
    let mut doc = shared_runtime();
    doc["units"][0]["releases"][0]["builds"][0]["needs"] = json!([need("n")]);
    assert_eq!(catalogue(&doc).resolve(&cpu(), &["m".into()]).unwrap().units.len(), 3);
    doc["units"][2]["releases"][0]["builds"][0]["needs"] = json!([need("m")]);
    denied(&doc, &cpu(), "dependency_cycle");
    doc["units"][1]["family"] = json!("unknown");
    doc["units"][0]["releases"][0]["builds"][0]["needs"][0]["optional"] = json!(true);
    let parsed = catalogue(&doc);
    let plan = parsed.resolve(&cpu(), &["m".into()]).unwrap();
    assert_eq!(plan.units.len(), 1);
    assert!(plan.units[0].build.needs.is_empty());
    assert_eq!(parsed.resolve(&cpu(), &["n".into(), "m".into()]).unwrap_err().code, "unsupported_family");
    doc["units"][0]["releases"][0]["builds"][0]["needs"] = json!([need("absent")]);
    invalid(&doc, "unknown_dependency");
}

#[test]
fn exact_shared_versions_and_conflicts() {
    let mut doc = shared_runtime();
    newer(&mut doc["units"][2]);
    let both = ["m".into(), "n".into()];
    doc["units"][0]["releases"][0]["builds"][0]["needs"][0]["release_id"] = json!("10");
    assert_eq!(catalogue(&doc).resolve(&cpu(), &both).unwrap_err().code, "version_conflict");
    newer(&mut doc["units"][0]);
    doc["units"][0]["releases"][0]["builds"][0]["needs"][0]["release_id"] = json!("2");
    let parsed = catalogue(&doc);
    let plan = parsed.resolve(&cpu(), &both).unwrap();
    assert_eq!(plan.units[1].release_id, "2");
    assert_eq!(plan.units[1].skipped[0].cause.code, "version_conflict");
    doc["units"][0]["releases"].as_array_mut().unwrap().pop();
    doc["units"][0]["releases"][0]["builds"][0]["needs"][0]["abi"] = json!("wrong");
    denied(&doc, &cpu(), "dependency_abi");
    doc["units"][0]["releases"][0]["builds"][0]["needs"][0]["release_id"] = json!("99");
    denied(&doc, &cpu(), "missing_release");
}

#[test]
fn strict_schema_ids_pins_roles_and_checked_totals() {
    let mut doc = document();
    doc["format"] = json!(2);
    invalid(&doc, "unsupported_format");
    let mut doc = document();
    doc["units"][0]["label"].as_object_mut().unwrap().remove("pt");
    invalid(&doc, "bad_document");
    for field in ["order", "version", "release_id"] {
        let mut doc = document();
        let original = doc["units"][0]["releases"][0][field].clone();
        newer(&mut doc["units"][0])[field] = original;
        invalid(&doc, "bad_release");
    }
    for (field, value, code) in [
        ("bytes", json!(0), "zero_bytes"),
        ("sha256", json!(""), "bad_sha256"),
        ("sha256", json!("z".repeat(64)), "bad_sha256"),
        ("root", json!("absolute"), "bad_document"),
        ("extract", json!("shell"), "bad_document"),
        ("role", json!("exe"), "role_mismatch"),
    ] {
        let mut doc = document();
        doc["files"][0][field] = value;
        invalid(&doc, code);
    }
    let mut doc = shared_runtime();
    doc["files"][0]["bytes"] = json!(u64::MAX);
    denied(&doc, &cpu(), "size_overflow");
    doc["files"][1]["file_id"] = json!("m");
    invalid(&doc, "duplicate_file");
    let mut doc = shared_runtime();
    doc["units"][1]["unit_id"] = json!("m");
    invalid(&doc, "duplicate_unit");
    let mut doc = document();
    let builds = doc["units"][0]["releases"][0]["builds"].as_array_mut().unwrap();
    builds.push(builds[0].clone());
    invalid(&doc, "ambiguous_build");
}

#[test]
fn windows_aliases_traversal_and_untrusted_destinations() {
    for path in ["/m/a", "m/../a", "m/./a", "m//a", "C:/a", "m/a:stream", r"\\server\a",
        r"m\a", "m/CON.txt", "aux/a", "COM1.bin", "m/a.", "m/a ", "m/NUL .txt", "m/A~1",
        "active.json", "ACTIVE.JSON/child", "active.json.tmp/child"] {
        let mut doc = document();
        doc["files"][0]["path"] = json!(path);
        invalid(&doc, "bad_path");
    }
    for path in ["M/A", "M", "m/a/child"] {
        let mut doc = shared_runtime();
        doc["files"][1]["path"] = json!(path);
        invalid(&doc, "destination_conflict");
    }
    for (field, value) in [("root", "tools"), ("path", "other/a")] {
        let mut doc = document();
        doc["files"][0][field] = json!(value);
        denied(&doc, &cpu(), "layout_denied");
    }
}

#[test]
fn unsafe_sources_commands_and_redaction() {
    for url in ["http://example.org/a", "file:///C:/a", "https://user:secret@example.org/a",
        "https://example.org/a?token=secret", "https://example.org/a#secret", "https://127.0.0.1/a",
        "https:///example.org/a", "https://example.org/ a"] {
        let mut doc = document();
        doc["files"][0]["mirrors"] = json!([url]);
        invalid(&doc, "bad_url");
        let error = parse(&serde_json::to_vec(&doc).unwrap()).unwrap_err();
        assert!(!format!("{error:?}").contains("secret"));
    }
    for key in ["command", "flags", "run"] {
        let mut doc = document();
        doc["units"][0]["releases"][0]["builds"][0]["requirements"][key] = json!("secret");
        invalid(&doc, "bad_document");
    }
    let error = catalogue(&document()).resolve(&cpu(), &["C:/secret".into()]).unwrap_err();
    assert_eq!(error.to_string(), "unknown_unit");
}

#[test]
fn archive_members_are_pinned_flattened_and_authorized() {
    let mut doc = shared_runtime();
    let member = json!({"path":"bin/lib.dll","role":"library","bytes":3,"sha256":"e".repeat(64)});
    doc["files"][0]["contents"] = json!([member]);
    invalid(&doc, "direct_contents");
    doc["files"][0]["extract"] = json!("flat");
    doc["files"][0]["marker"] = json!("m/lib.dll");
    denied(&doc, &cpu(), "layout_denied");
    let mut local = cpu();
    let rule = &mut local.adapters[0].files[0];
    rule.extract = Extract::Flat;
    rule.members.insert("bin/lib.dll".into(), "library".into());
    assert_eq!(catalogue(&doc).resolve(&local, &["m".into()]).unwrap().files.len(), 2);
    let mut altered = doc.clone();
    altered["files"][0]["contents"][0]["role"] = json!("installer");
    denied(&altered, &local, "layout_denied");
    let mut altered = doc.clone();
    altered["files"][1]["sha256"] = altered["files"][0]["sha256"].clone();
    altered["files"][1]["extract"] = json!("flat");
    altered["files"][1]["contents"] = json!([member]);
    altered["files"][1]["contents"][0]["sha256"] = json!("f".repeat(64));
    invalid(&altered, "pin_conflict");
    let mut altered = doc.clone();
    altered["files"][0]["contents"][0]["sha256"] = json!("");
    invalid(&altered, "bad_sha256");
    altered["files"][0]["contents"] = json!([]);
    invalid(&altered, "missing_contents");
    altered["files"][0]["contents"] = json!([member, member]);
    altered["files"][0]["contents"][1]["path"] = json!("other/LIB.dll");
    invalid(&altered, "destination_conflict");
    altered["files"][0]["contents"][1]["path"] = json!("../other.dll");
    invalid(&altered, "bad_path");
    doc["files"][0]["marker"] = json!("m/unlisted.dll");
    invalid(&doc, "bad_marker");
}

#[test]
fn trainer_compatibility_is_a_whole_host_tuple() {
    let mut doc = native("windows", "x86_64", "cpu");
    doc["units"][0]["kind"] = json!("trainer");
    let training = json!({"base_revision":"rev1","quant":"q8","resume_schema":1,"outputs":["gguf"]});
    doc["units"][0]["releases"][0]["builds"][0]["requirements"] = json!({"training":training});
    let mut local = cpu();
    let mut trainer = adapter(Kind::Trainer, Root::Tools);
    trainer.training = Some(serde_json::from_value(training).unwrap());
    local.adapters.push(trainer);
    assert_eq!(catalogue(&doc).resolve(&local, &["m".into()]).unwrap().bytes, 1);
    for (field, value) in [("quant", json!("q4")), ("base_revision", json!("rev2")),
        ("resume_schema", json!(2)), ("outputs", json!(["exe"]))] {
        let mut changed = doc.clone();
        changed["units"][0]["releases"][0]["builds"][0]["requirements"]["training"][field] = value;
        denied(&changed, &local, "unsupported_training");
    }
}

fn archive(extract: &str, names: &[&str]) -> Value {
    let mut doc = native("windows", "x86_64", "cpu");
    let file = &mut doc["files"][0];
    file["extract"] = json!(extract);
    file["contents"] = json!(names.iter().enumerate().map(|(index, name)| json!({
        "path":name, "role":format!("member-{index}"), "bytes":7, "sha256":"e".repeat(64)
    })).collect::<Vec<_>>());
    doc
}

#[test]
fn tree_and_pick_project_real_members_not_archive_names() {
    for (mode, extract, names, marker) in [
        ("tree", Extract::Tree, ["ort/lib/ort.dll", "ort/bin/ort.dll"], "m/ort/lib/ort.dll"),
        ("pick", Extract::Pick, ["video/ffmpeg.exe", "probe/ffprobe.exe"], "m/ffprobe.exe"),
    ] {
        let mut doc = archive(mode, &names);
        doc["files"][0]["marker"] = json!(marker);
        let mut local = cpu();
        let rule = &mut local.adapters[2].files[0];
        rule.extract = extract;
        rule.members = names.into_iter().enumerate()
            .map(|(i, name)| (name.to_string(), format!("member-{i}"))).collect();
        let parsed = catalogue(&doc);
        let plan = parsed.resolve(&local, &["m".into()]).unwrap();
        let file = plan.files[0];
        assert_eq!(file.marker_bytes(), Some(7));
        assert!(file.contents.iter().any(|m| file.member_path(m) == marker && m.bytes == 7));
        let mut changed = doc.clone();
        changed["files"][0]["contents"][0]["path"] = json!("../danger");
        invalid(&changed, "bad_path");
        changed["files"][0]["contents"][0]["path"] = json!(names[0]);
        changed["files"][0]["contents"][0]["role"] = json!("member-1");
        invalid(&changed, "bad_roles");
        changed["files"][0]["contents"][0]["role"] = json!("other");
        denied(&changed, &local, "layout_denied");
        doc["files"][0]["marker"] = json!("m/wrong");
        invalid(&doc, "bad_marker");
    }
    invalid(&archive("pick", &["ffmpeg.exe", "x/ffplay.exe"]), "bad_pick");
    invalid(&archive("pick", &["ffmpeg.exe", "x/ffmpeg.exe"]), "destination_conflict");
    invalid(&archive("pick", &["ffmpeg", "ffprobe"]), "bad_platform");
    invalid(&archive("libs", &["STUBS/bin/lib.dll"]), "bad_library");
    invalid(&archive("libs", &["bin/lib.so.12"]), "bad_platform");
    invalid(&archive("libs", &["bin/run.exe"]), "bad_library");
    let mut tree = archive("tree", &["ort/lib/ort.dll"]);
    let mut direct = document()["files"][0].clone();
    direct["file_id"] = json!("other");
    direct["root"] = json!("tools");
    direct["path"] = json!("M/ort/lib/ort.dll");
    tree["files"].as_array_mut().unwrap().push(direct);
    invalid(&tree, "destination_conflict");
}

#[test]
fn clients_only_see_protocols_with_local_consumers() {
    let mut doc = document();
    newer(&mut doc["units"][0])["protocol"] = json!("p2");
    let parsed = catalogue(&doc);
    let ids = ["m".into()];
    let older = parsed.resolve(&cpu(), &ids).unwrap();
    assert_eq!(older.units[0].release_id, "2");
    assert_eq!(older.units[0].skipped[0].cause.code, "unsupported_protocol");
    let mut current = cpu();
    let mut second = adapter(Kind::Model, Root::Models);
    second.protocol = "p2".into();
    current.adapters.push(second);
    assert_eq!(parsed.resolve(&current, &ids).unwrap().units[0].release_id, "10");
    let exact = [("m".into(), "10".into())].into();
    assert_eq!(parsed.resolve_exact(&cpu(), &ids, &exact).unwrap_err().code, "unsupported_protocol");
    doc["units"][0]["releases"][1]["withdrawn"] = json!(true);
    assert_eq!(catalogue(&doc).resolve_exact(&current, &ids, &exact).unwrap_err().code, "withdrawn");
}

#[test]
fn exact_release_uses_the_same_closure_and_versioned_destination_policy() {
    let mut doc = shared_runtime();
    doc["files"][0]["path"] = json!("m/2/a");
    let mut next = doc["files"][0].clone();
    next["file_id"] = json!("new");
    next["path"] = json!("m/10/a");
    next["sha256"] = json!("f".repeat(64));
    doc["files"].as_array_mut().unwrap().push(next);
    newer(&mut doc["units"][0])["builds"][0]["roles"][0]["file_id"] = json!("new");
    let mut local = cpu();
    local.adapters[0].files[0].path = "{unit_id}/{release_id}/a".into();
    let ids = ["m".into()];
    let exact = [("m".into(), "2".into())].into();
    let parsed = catalogue(&doc);
    assert_eq!(parsed.resolve(&local, &ids).unwrap().units[1].release_id, "10");
    let pinned = parsed.resolve_exact(&local, &ids, &exact).unwrap();
    assert!(pinned.units[1].pinned);
    assert_eq!(pinned.units[1].release_id, "2");
    assert_eq!(pinned.units[0].unit_id, "rt");
    doc["units"][2]["releases"][0]["withdrawn"] = json!(true);
    assert_eq!(catalogue(&doc).resolve_exact(&local, &ids, &exact).unwrap_err().code, "withdrawn");
    doc["units"][2]["releases"][0]["withdrawn"] = json!(false);
    doc["files"][0]["path"] = json!("m/3/a");
    assert_eq!(catalogue(&doc).resolve_exact(&local, &ids, &exact).unwrap_err().code, "layout_denied");
    doc["files"][0]["path"] = json!("m/10/a");
    invalid(&doc, "destination_conflict");
    doc["files"][0]["path"] = json!("runtime/rt/a");
    invalid(&doc, "destination_conflict");
}
