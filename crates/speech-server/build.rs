use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub type Names<'a> = BTreeMap<&'a str, (&'a str, BTreeSet<&'a str>)>;

pub fn parse(table: &str) -> Result<Names<'_>, String> {
    let mut names = Names::new();
    for line in table.lines() {
        let columns: Vec<_> = line.split('\t').collect();
        let [slug, family, stages] = columns.as_slice() else { return Err(line.into()) };
        let mut allowed = BTreeSet::new();
        if !slug.starts_with(|c: char| c.is_ascii_lowercase())
            || !slug.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
            || matches!(*slug, "packages" | "slots" | "synthesis" | "tests")
            || !matches!(*family, "-" | "audio" | "analysis" | "tts")
            || !stages.split(',').all(|s| matches!(s, "tts" | "asr" | "ops" | "live" | "vc" | "duplex")
                && allowed.insert(s))
            || names.insert(*slug, (*family, allowed)).is_some()
        {
            return Err(line.into());
        }
    }
    if names.is_empty() { return Err("empty slot table".into()); }
    Ok(names)
}

pub fn present<'a>(dir: &Path, names: &Names<'a>) -> std::io::Result<BTreeSet<&'a str>> {
    let mut found = BTreeSet::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(file) = name.to_str() else { continue };
        let lower = file.to_ascii_lowercase();
        let Some(stem) = lower.strip_suffix(".rs") else { continue };
        let Some((&slug, _)) = names.get_key_value(stem) else { continue };
        if file != lower || !entry.file_type()?.is_file() || !found.insert(slug) {
            return Err(std::io::Error::other(format!("invalid profile file: {file}")));
        }
    }
    Ok(found)
}

#[cfg(not(test))]
#[allow(dead_code)]
fn main() -> std::io::Result<()> {
    let dir = Path::new("src/engines/profiles");
    let table = dir.join("slot_names.tsv");
    println!("cargo:rerun-if-changed={}", dir.display());
    println!("cargo:rerun-if-changed={}", table.display());
    let source = std::fs::read_to_string(table)?;
    let names = parse(&source).expect("invalid slot_names.tsv");
    for slug in names.keys() {
        println!("cargo:rustc-check-cfg=cfg(speech_profile, values(\"{slug}\"))");
    }
    for slug in present(dir, &names)? {
        println!("cargo:rustc-cfg=speech_profile=\"{slug}\"");
    }
    Ok(())
}
