use super::super::*;
use serde_json::{json, Value};

fn catalogue() -> Value {
    let archive = |file_id: &str, path: &str, member: &str, digest: &str| json!({
        "file_id": file_id, "role": "bundle", "root": "runtime", "path": path,
        "url": format!("https://example.org/{file_id}"), "bytes": 100,
        "sha256": digest.repeat(64), "extract": "flat", "marker": member,
        "contents": [{
            "path": format!("bin/{member}"), "role": "payload",
            "bytes": 90, "sha256": digest.repeat(64)
        }]
    });
    let build = |os: &str, file_id: &str| json!({
        "variant": "standard", "os": os, "arch": "x86_64", "backend": "cpu",
        "roles": [{"role": "bundle", "file_id": file_id}]
    });
    json!({
        "format": 1,
        "files": [
            archive("win", "bundle.zip", "Payload", "a"),
            archive("lin", "BUNDLE.zip", "payload", "b")
        ],
        "units": [{
            "unit_id": "sample", "kind": "data", "family": "sample",
            "label": {"en":"a","ru":"a","zh":"a","es":"a","fr":"a","pt":"a"},
            "releases": [{
                "release_id": "r1", "version": "1", "order": 1, "protocol": "v1", "abi": "v1",
                "builds": [build("windows", "win"), build("linux", "lin")]
            }]
        }]
    })
}

fn rejected(doc: &Value, code: &str) {
    assert_eq!(parse(&serde_json::to_vec(doc).unwrap()).unwrap_err().code, code);
}

#[test]
fn shared_archive_receipt_and_marker_resolve_only_on_their_os() {
    let packages = parse(&serde_json::to_vec(&catalogue()).unwrap()).unwrap();
    let mut host = Host {
        os: "any".into(), arch: "x86_64".into(), backend: "cpu".into(),
        variants: BTreeMap::new(), features: BTreeSet::new(), driver: None, libc: None,
        adapters: vec![Adapter {
            kind: Kind::Data, family: "sample".into(), protocol: "v1".into(),
            abi: "v1".into(), variant: "standard".into(), training: None,
            files: vec![FileRule {
                role: "bundle".into(), root: Root::Runtime, path: "bundle.zip".into(),
                extract: Extract::Flat,
                members: BTreeMap::from([("bin/Payload".into(), "payload".into())]),
            }],
        }],
    };
    let requested = ["sample".into()];
    assert_eq!(packages.resolve(&host, &requested).unwrap_err().code, "os_unavailable");
    host.os = "windows".into();
    let windows = packages.resolve(&host, &requested).unwrap();
    assert_eq!(windows.files, vec![&packages.files()[0]]);
    host.os = "linux".into();
    let rule = &mut host.adapters[0].files[0];
    rule.path = "BUNDLE.zip".into();
    rule.members = BTreeMap::from([("bin/payload".into(), "payload".into())]);
    let linux = packages.resolve(&host, &requested).unwrap();
    assert_eq!(linux.files, vec![&packages.files()[1]]);
}

#[test]
fn all_units_and_releases_contribute_to_os_overlap() {
    let mut doc = catalogue();
    let mut other = doc["units"][0].clone();
    other["unit_id"] = json!("other");
    let mut extra = other["releases"][0].clone();
    extra["release_id"] = json!("r2");
    extra["version"] = json!("2");
    extra["order"] = json!(2);
    extra["builds"] = json!([{
        "variant": "other", "os": "macos", "arch": "arm64", "backend": "gpu",
        "roles": [{"role": "bundle", "file_id": "win"}]
    }]);
    other["releases"].as_array_mut().unwrap().push(extra);
    doc["units"].as_array_mut().unwrap().push(other);
    parse(&serde_json::to_vec(&doc).unwrap()).unwrap();
    doc["units"][1]["releases"][1]["builds"][0]["os"] = json!("linux");
    rejected(&doc, "destination_conflict");
}

#[test]
fn unknown_any_and_unreferenced_never_establish_disjointness() {
    let mut doc = catalogue();
    doc["units"][0]["releases"][0]["builds"][1]["os"] = json!("other");
    rejected(&doc, "bad_platform");
    for selector in ["os", "arch", "backend"] {
        doc["units"][0]["releases"][0]["builds"][1][selector] = json!("any");
    }
    doc["units"][0]["releases"][0]["builds"][1]["variant"] = json!("neutral");
    rejected(&doc, "destination_conflict");
    doc["units"][0]["releases"][0]["builds"].as_array_mut().unwrap().pop();
    rejected(&doc, "destination_conflict");
}

#[test]
fn file_directory_prefix_is_global_across_roots_in_both_orders() {
    let mut doc = catalogue();
    doc["files"][1]["root"] = json!("models");
    doc["files"][1]["path"] = json!("runtime/PAYLOAD/other.zip");
    doc["files"][1]["marker"] = json!("runtime/PAYLOAD/payload");
    rejected(&doc, "destination_conflict");
    doc["files"].as_array_mut().unwrap().reverse();
    rejected(&doc, "destination_conflict");
}

#[test]
fn same_os_rejects_member_and_receipt_collisions_even_with_distinct_archives() {
    for path in ["other.zip", "payload", "bundle.zip.json"] {
        let mut doc = catalogue();
        doc["files"][1]["path"] = json!(path);
        if path != "other.zip" {
            doc["files"][1]["contents"][0]["path"] = json!("bin/other");
            doc["files"][1]["marker"] = json!("other");
        }
        parse(&serde_json::to_vec(&doc).unwrap()).unwrap();
        doc["units"][0]["releases"][0]["builds"][1]["os"] = json!("windows");
        doc["units"][0]["releases"][0]["builds"][1]["arch"] = json!("arm64");
        rejected(&doc, "destination_conflict");
    }
}

#[test]
fn disjoint_builds_still_check_pins_and_flattened_duplicates() {
    let mut doc = catalogue();
    doc["files"][1]["sha256"] = json!("a".repeat(64));
    rejected(&doc, "pin_conflict");
    let mut doc = catalogue();
    doc["files"][1]["contents"].as_array_mut().unwrap().push(json!({
        "path": "other/PAYLOAD", "role": "duplicate", "bytes": 1, "sha256": "c".repeat(64)
    }));
    rejected(&doc, "destination_conflict");
}
