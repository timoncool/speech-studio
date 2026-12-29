#[path = "src/standalone/payload.rs"]
mod payload;

use std::env;
use std::fs;
use std::path::{Component, Path, PathBuf};

fn metadata(path: &Path) -> fs::Metadata {
    let meta = fs::symlink_metadata(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        assert_eq!(meta.file_attributes() & 0x400, 0, "Reparse point: {}", path.display());
    }
    assert!(!meta.is_symlink(), "Symlink: {}", path.display());
    meta
}

fn collect(dir: &Path, prefix: &str, files: &mut Vec<(String, Vec<u8>)>) {
    println!("cargo:rerun-if-changed={}", dir.display());
    for item in fs::read_dir(dir).unwrap() {
        let item = item.unwrap();
        let path = item.path();
        let name = item.file_name().into_string().expect("Invalid Unicode resource name");
        let relative = format!("{prefix}{name}");
        let meta = metadata(&path);
        if meta.is_dir() {
            assert!(matches!(relative.as_str(), "frontend" | "frontend/dist" | "frontend/dist/assets"
                | "models" | "models/higgs-engine"), "Unexpected directory: {relative}");
            collect(&path, &format!("{relative}/"), files);
        } else {
            assert!(meta.is_file() && payload::allowed(&relative), "Unexpected file: {relative}");
            println!("cargo:rerun-if-changed={}", path.display());
            files.push((relative, fs::read(path).unwrap()));
        }
    }
}

fn embed(root: PathBuf) {
    assert_eq!(env::var("CARGO_CFG_TARGET_OS").unwrap(), "windows");
    assert_eq!(env::var("CARGO_CFG_TARGET_ARCH").unwrap(), "x86_64");
    assert!(root.is_absolute() && !root.components().any(|c| c == Component::ParentDir),
        "SPEECH_STANDALONE_STAGING must be an absolute staging path");
    for dir in root.ancestors().collect::<Vec<_>>().into_iter().rev() {
        assert!(metadata(dir).is_dir(), "Not a directory: {}", dir.display());
    }
    let mut files = Vec::new();
    collect(&root, "", &mut files);
    let version = env!("CARGO_PKG_VERSION");
    let (bytes, id) = payload::pack(version, files).expect("Invalid standalone staging");
    let verified = payload::verify(&bytes, version, &id).unwrap();

    // The release gate is the source of the pins; the staging directory cannot supply them.
    let (_, script) = include_str!("../../scripts/build-release.ps1")
        .split_once("$bundledRuntime = [ordered]@{").unwrap();
    let (table, _) = script.split_once("\n}").unwrap();
    let pins: Vec<_> = table.lines().filter(|line| !line.trim().is_empty())
        .map(|line| line.split_whitespace().collect::<String>()).collect();
    let mut count = 0;
    for (path, data) in &verified.files {
        if let Some(name) = path.strip_prefix(payload::RUNTIME) {
            let pin = format!("'{name}'=@{{Size={};Sha256='{}'}}", data.len(), payload::digest(data));
            assert!(pins.contains(&pin), "VC145 size or SHA-256 mismatch: {name}");
            count += 1;
        }
    }
    assert_eq!(count, pins.len(), "Incomplete runtime");
    assert_eq!(verified.version, version);
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(out.join("standalone.bin"), &bytes).unwrap();
    println!("cargo:rustc-env=SPEECH_RESOURCE_ID={}", verified.id);
    println!("cargo:rustc-cfg=speech_standalone");
    // The external webviews use the verified SPA, never a second copy from the checkout.
    let config = r#"{"build":{"frontendDist":[]}}"#;
    env::set_var("TAURI_CONFIG", config);
    println!("cargo:rustc-env=TAURI_CONFIG={config}");
}

fn main() {
    println!("cargo:rustc-check-cfg=cfg(speech_standalone)");
    println!("cargo:rerun-if-env-changed=SPEECH_STANDALONE_STAGING");
    if let Some(root) = env::var_os("SPEECH_STANDALONE_STAGING") {
        embed(root.into());
    }
    tauri_build::build();
}
