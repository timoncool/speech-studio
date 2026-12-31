use super::*;
use sha2::Digest;
use speech_setup::{Delivery, Requirement};
use std::env::consts::OS;

pub(super) const BUILDS: Builds = Builds {
    audio: Build::Cuda13,
    llama: Build::Vulkan,
    qwen: Some(Build::Cuda12),
};

pub(super) fn replacement(url: &str) -> FileOverride {
    FileOverride { url: url.into(), size: 123, sha256: "a".repeat(64), mirrors: vec![] }
}

pub(super) fn fixture(catalogue: Catalogue) -> Loaded {
    let json = serde_json::to_vec(&catalogue).unwrap();
    Loaded { catalogue: parse(&json).unwrap(), json, signature: vec![], source: "downloaded",
        package_digest: Default::default() }
}

fn catalogue(entries: impl IntoIterator<Item = (String, ComponentOverride)>) -> Loaded {
    fixture(Catalogue {
        schema: 1,
        product: PRODUCT.into(),
        revision: 2,
        updated_at: "2026-12-11".into(),
        components: entries.into_iter().collect(),
    })
}

const fn file(dest_rel: &'static str, extract: Extract) -> FileSpec {
    FileSpec { url: "https://example.org/old", dest_rel, size: 7, sha256: "0", extract }
}

fn component(id: &'static str, files: &'static [FileSpec]) -> Component {
    Component {
        id,
        name: id.into(),
        purpose: String::new(),
        requirement: Requirement::Optional,
        delivery: Delivery::Download,
        size: files.iter().map(|file| file.size).sum(),
        files,
        markers: &[],
        external_url: None,
    }
}

static QWEN: &[FileSpec] = &[file("models/qwen3-tts/ggml-cuda.dll", Extract::None)];
static AUDIO: &[FileSpec] = &[file("tools/audiocpp/_server.zip", Extract::Flat)];
static LLAMA: &[FileSpec] = &[file("tools/llama-vulkan/_llama.zip", Extract::Flat)];

#[cfg(windows)]
#[test]
fn signed_windows_pins_follow_each_selected_build() {
    static CASES: &[(Build, &str, &[FileSpec], &str, &[FileSpec])] = &[
        (Build::Cuda13, "llama", &[file("tools/llama/_llama.zip", Extract::Flat)], "audiocpp-cuda13", AUDIO),
        (Build::Cuda12, "llama-cuda12", &[file("tools/llama-cuda12/_llama.zip", Extract::Flat)],
            "audiocpp-cuda12", &[file("tools/audiocpp-cuda12/_server.zip", Extract::Flat)]),
        (Build::Vulkan, "llama-vulkan", LLAMA, "audiocpp-vulkan", &[file("tools/audiocpp-vulkan/_server.zip", Extract::Flat)]),
        (Build::Cpu, "llama-cpu", &[file("tools/llama-cpu/_llama.zip", Extract::Flat)],
            "audiocpp-cpu", &[file("tools/audiocpp-cpu/_server.zip", Extract::Flat)]),
    ];
    let signed = super::tests::revision_one();
    let check = |builds, original: Component, key: &str| {
        let file = &original.files[0];
        let pin = match &signed.catalogue.components[&format!("{key}@windows")] {
            ComponentOverride::Single(pin) => pin,
            ComponentOverride::Files { files } => &files[file.dest_rel],
        };
        let changed = apply_to_manifest(&signed, builds, vec![original.clone()]);
        let [updated] = changed[0].files else { panic!("{key}") };
        assert_eq!(changed[0].id, original.id);
        assert_eq!(changed[0].size, pin.size);
        assert_eq!((updated.dest_rel, updated.extract), (file.dest_rel, file.extract));
        assert_eq!((updated.url, updated.size, updated.sha256), (pin.url.as_str(), pin.size, pin.sha256.as_str()), "{key}");
    };
    for &(build, llama, llama_files, audio, audio_files) in CASES {
        let builds = Builds { llama: build, audio: build, ..BUILDS };
        check(builds, component("llama", llama_files), llama);
        check(builds, component("higgs-engine", audio_files), audio);
    }
    for (build, key) in [(Build::Cuda12, "qwen3-tts-cuda12"), (Build::Cuda13, "qwen3-tts-cuda13")] {
        check(Builds { qwen: Some(build), ..BUILDS }, component("qwen3-tts-cuda", QWEN), key);
    }
}

#[test]
fn separate_build_choices_and_shared_qwen_destination_use_exact_pins() {
    let single = |url| ComponentOverride::Single(replacement(url));
    let loaded = catalogue([
        (format!("llama@{OS}"), single("https://example.org/cuda13")),
        ("llama-vulkan".into(), single("https://example.org/vulkan")),
        (format!("audiocpp-cuda13@{OS}"), single("https://example.org/audio")),
        ("qwen3-tts-cuda12".into(), single("https://example.org/neutral")),
        (format!("qwen3-tts-cuda12@{OS}"), single("https://example.org/q12")),
        (format!("qwen3-tts-cuda13@{OS}"), single("https://example.org/q13")),
    ]);
    let qwen = component("qwen3-tts-cuda", QWEN);
    let base = vec![component("llama", LLAMA), component("higgs-engine", AUDIO), qwen.clone()];
    let changed = apply_to_manifest(&loaded, BUILDS, base);
    assert_eq!(changed[0].files[0].url, "https://example.org/vulkan");
    assert_eq!(changed[1].files[0].url, "https://example.org/audio");
    assert_eq!(changed[2].files[0].url, "https://example.org/q12");
    let other = Builds { qwen: Some(Build::Cuda13), ..BUILDS };
    assert_eq!(apply_to_manifest(&loaded, other, vec![qwen.clone()])[0].files[0].url, "https://example.org/q13");
    let absent = Builds { qwen: None, ..BUILDS };
    assert!(std::ptr::eq(apply_to_manifest(&loaded, absent, vec![qwen])[0].files, QWEN));
}

#[test]
fn aliases_reject_foreign_platforms_unrelated_paths_and_ambiguous_group_pins() {
    let wrong = ComponentOverride::Single(replacement("https://example.org/wrong"));
    let other_os = if OS == "windows" { "linux" } else { "windows" };
    let paths = ComponentOverride::Files {
        files: [LLAMA, AUDIO, QWEN].map(|files| (files[0].dest_rel.into(), replacement("https://example.org/unrelated"))).into(),
    };
    let loaded = catalogue([
        (format!("llama@{OS}"), wrong.clone()),
        ("higgs-engine".into(), wrong.clone()),
        ("qwen3-tts-cuda13".into(), wrong.clone()),
        (format!("llama-vulkan@{other_os}"), wrong.clone()),
        (format!("audiocpp-cuda13@{other_os}"), paths.clone()),
        (format!("qwen3-tts-cuda12@{other_os}"), wrong),
        (format!("qwen3-tts-cuda@{OS}"), paths.clone()),
        ("unrelated".into(), paths),
    ]);
    let base = vec![component("llama", LLAMA), component("higgs-engine", AUDIO), component("qwen3-tts-cuda", QWEN)];
    let changed = apply_to_manifest(&loaded, BUILDS, base.clone());
    for (before, after) in base.iter().zip(changed) {
        assert!(std::ptr::eq(before.files, after.files), "{}", before.id);
    }
}

#[test]
fn legacy_groups_require_the_unambiguous_full_archive_path() {
    let group = |path: &str, url| ComponentOverride::Files { files: BTreeMap::from([(path.into(), replacement(url))]) };
    let base = vec![component("llama", LLAMA), component("higgs-engine", AUDIO)];
    let loaded = catalogue([
        (format!("llama@{OS}"), group(LLAMA[0].dest_rel, "https://example.org/llama")),
        ("higgs-engine".into(), group(AUDIO[0].dest_rel, "https://example.org/audio")),
    ]);
    let changed = apply_to_manifest(&loaded, BUILDS, base.clone());
    assert_eq!(changed[0].files[0].url, "https://example.org/llama");
    assert_eq!(changed[1].files[0].url, "https://example.org/audio");
    let ambiguous = catalogue([
        ("llama".into(), group("_llama.zip", "https://example.org/basename")),
        (format!("higgs-engine@{OS}"), group(AUDIO[0].dest_rel, "https://example.org/one")),
        ("higgs-engine".into(), group(AUDIO[0].dest_rel, "https://example.org/two")),
    ]);
    let unchanged = apply_to_manifest(&ambiguous, BUILDS, base);
    assert!(std::ptr::eq(unchanged[0].files, LLAMA));
    assert!(std::ptr::eq(unchanged[1].files, AUDIO));
}

#[test]
fn metal_does_not_inherit_the_cuda13_pin() {
    const MAC_AUDIO: &[FileSpec] = &[file("tools/audiocpp-metal/_server.tar.gz", Extract::Flat)];
    static MAC_LLAMA: &[FileSpec] = &[file("tools/llama-cpu/_llama.tar.gz", Extract::Flat)];
    let builds = Builds { audio: Build::Metal, llama: Build::Metal, qwen: Some(Build::Metal) };
    let loaded = catalogue([
        ("llama".into(), ComponentOverride::Single(replacement("https://example.org/cuda13"))),
        ("audiocpp-metal".into(), ComponentOverride::Single(replacement("https://example.org/metal"))),
        ("llama@macos".into(), ComponentOverride::Single(replacement("https://example.org/mac"))),
    ]);
    let base = vec![component("llama", MAC_LLAMA), component("higgs-engine", MAC_AUDIO)];
    let changed = apply_to_manifest(&loaded, builds, base);
    if cfg!(target_os = "macos") {
        assert_eq!(changed[0].files[0].url, "https://example.org/mac");
    } else {
        assert!(std::ptr::eq(changed[0].files, MAC_LLAMA));
    }
    assert_eq!(changed[1].files[0].url, "https://example.org/metal");
}

#[test]
fn ordinary_components_keep_platform_path_index_basename_and_legacy_keys() {
    const FILES: &[FileSpec] = &[
        file("models/a", Extract::None),
        file("models/b", Extract::None),
        file("models/c", Extract::None),
    ];
    let group = ComponentOverride::Files {
        files: ["models/a", "0", "a", "1", "b", "c"].map(|key| {
            (key.into(), replacement(&format!("https://example.org/{key}")))
        }).into(),
    };
    let single = ComponentOverride::Single(replacement("https://example.org/single"));
    let loaded = catalogue([
        (format!("model@{OS}"), group),
        ("model".into(), ComponentOverride::Files {
            files: BTreeMap::from([("models/a".into(), replacement("https://example.org/neutral"))]),
        }),
        ("audiocpp-cpu:models/a".into(), single.clone()),
        ("qwen3-tts-vulkan/models/a".into(), single.clone()),
        ("transcribe-engine[0]".into(), single.clone()),
        ("ordinary".into(), single),
    ]);
    let mut base = vec![component("model", FILES)];
    for id in ["audiocpp-cpu", "qwen3-tts-vulkan", "transcribe-engine", "ordinary"] {
        base.push(component(id, &FILES[..1]));
    }
    let changed = apply_to_manifest(&loaded, BUILDS, base);
    assert_eq!(changed[0].files[0].url, "https://example.org/models/a");
    assert_eq!(changed[0].files[1].url, "https://example.org/1");
    assert_eq!(changed[0].files[2].url, "https://example.org/c");
    for item in &changed[1..] {
        assert_eq!(item.files[0].url, "https://example.org/single", "{}", item.id);
    }
}

#[test]
fn changed_qwen_library_is_installed_only_at_the_new_size() {
    let root = tempfile::tempdir().unwrap();
    let mut qwen = component("qwen3-tts-cuda", QWEN);
    qwen.markers = &[Marker { rel: "models/qwen3-tts/ggml-cuda.dll", expect: 7 }];
    let content = b"new library bytes";
    let mut pin = replacement("https://example.org/qwen");
    pin.size = content.len() as u64;
    pin.sha256 = sha2::Sha256::digest(content).iter().map(|byte| format!("{byte:02x}")).collect();
    let loaded = catalogue([(format!("qwen3-tts-cuda12@{OS}"), ComponentOverride::Single(pin))]);
    let path = root.path().join(QWEN[0].dest_rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, b"old dll").unwrap();
    let changed = apply_to_manifest(&loaded, BUILDS, vec![qwen.clone()]);
    assert_eq!(changed[0].markers[0].expect, content.len() as u64);
    assert!(!speech_setup::component_status(root.path(), &changed[0]).installed);
    std::fs::write(&path, content).unwrap();
    for _ in 0..2 {
        let current = apply_to_manifest(&loaded, BUILDS, vec![qwen.clone()]);
        assert!(std::ptr::eq(changed[0].files, current[0].files));
        assert!(std::ptr::eq(changed[0].markers, current[0].markers));
        let status = speech_setup::component_status(root.path(), &current[0]);
        assert!(status.installed, "{:?}", status.missing);
        assert!(status.missing.is_empty());
        assert_eq!(status.space_needed, 0);
        assert_eq!(status.bytes_on_disk, content.len() as u64);
    }
}

#[test]
fn same_revision_rollback_keeps_mixed_and_independent_marker_tables() {
    const FILES: &[FileSpec] = &[
        file("models/new/data", Extract::None),
        file("models/other/data", Extract::None),
        file("models/archive.zip", Extract::Flat),
    ];
    let mut mixed = component("mixed", FILES);
    mixed.markers = &[
        Marker { rel: "models/new/data", expect: 7 },
        Marker { rel: "models/new/data", expect: 0 },
        Marker { rel: "models/other/data", expect: 7 },
        Marker { rel: "models/archive.zip", expect: 7 },
        Marker { rel: "models/unpacked", expect: 42 },
    ];
    let mut independent = mixed.clone();
    independent.markers = &[Marker { rel: "models/new/data", expect: 0 }];
    let base = vec![mixed, independent];
    let revision = |size| {
        let mut direct = replacement("https://example.org/direct");
        direct.size = size;
        let files = BTreeMap::from([
            (FILES[0].dest_rel.into(), direct),
            (FILES[2].dest_rel.into(), replacement("https://example.org/archive")),
        ]);
        catalogue([("mixed".into(), ComponentOverride::Files { files })])
    };
    let a = revision(11);
    let b = revision(19);
    let first = apply_to_manifest(&a, BUILDS, base.clone());
    let second = apply_to_manifest(&b, BUILDS, base.clone());
    let restored = apply_to_manifest(&a, BUILDS, base.clone());
    for (changed, size) in [(&first, 11), (&second, 19), (&restored, 11)] {
        assert_eq!(changed[0].size, size + 7 + 123);
        assert_eq!(changed[0].files[0].size, size);
        assert_eq!(changed[0].files[2].extract, Extract::Flat);
        assert_eq!(changed[0].markers.iter().map(|m| m.expect).collect::<Vec<_>>(), [size, 0, 7, 7, 42]);
        assert!(std::ptr::eq(changed[1].markers, base[1].markers));
        assert_eq!(changed[1].files[0].size, size);
    }
    assert!(std::ptr::eq(first[0].files, restored[0].files));
    assert!(std::ptr::eq(first[0].markers, restored[0].markers));
}
