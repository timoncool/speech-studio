use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

pub const INDEX: &str = "frontend/dist/index.html";
pub const RUNTIME: &str = "models/higgs-engine/";
const LIBRARIES: [&str; 6] = [
    "MSVCP140.dll",
    "MSVCP140_1.dll",
    "MSVCP140_ATOMIC_WAIT.dll",
    "VCOMP140.DLL",
    "VCRUNTIME140.dll",
    "VCRUNTIME140_1.dll",
];

pub struct Payload<'a> {
    pub version: &'a str,
    pub id: String,
    pub files: Vec<(&'a str, &'a [u8])>,
}

pub fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

fn valid_component(part: &str) -> bool {
    let stem = part.split('.').next().unwrap().trim_end().to_uppercase();
    !part.is_empty()
        && !part.starts_with('.')
        && !part.ends_with(['.', ' '])
        && part.encode_utf16().count() <= 255
        && !part.chars().any(|c| c.is_control() || r#"\/:*?"<>|"#.contains(c))
        && !matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        && !["COM", "LPT"].iter().any(|prefix| {
            stem.strip_prefix(prefix).is_some_and(|n| {
                n.chars().count() == 1 && "0123456789¹²³".contains(n)
            })
        })
}

pub fn allowed(path: &str) -> bool {
    if !path.split('/').all(valid_component) {
        return false;
    }
    if let Some(name) = path.strip_prefix(RUNTIME) {
        return LIBRARIES.contains(&name);
    }
    if matches!(path, INDEX | "frontend/dist/favicon.svg") {
        return true;
    }
    let Some(asset) = path.strip_prefix("frontend/dist/assets/") else { return false };
    let Some((stem, ext)) = asset.rsplit_once('.') else { return false };
    // Vite emits a flat assets directory with a URL-safe eight-character content suffix.
    let Some((name, suffix)) = stem.split_at_checked(stem.len().saturating_sub(9)) else { return false };
    !asset.contains('/') && !name.is_empty() && suffix.starts_with('-')
        && suffix.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        && matches!(ext, "js" | "css" | "svg" | "png" | "jpg" | "webp" | "woff2" | "woff" | "wasm")
}

pub fn pack(version: &str, mut files: Vec<(String, Vec<u8>)>) -> Result<(Vec<u8>, String), String> {
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut manifest = format!("{version}\n");
    for (path, bytes) in &files {
        if !allowed(path) {
            return Err(format!("Unexpected resource: {path}"));
        }
        manifest.push_str(&format!("{path}\t{}\t{}\n", bytes.len(), digest(bytes)));
    }
    manifest.push('\n');
    let id = digest(manifest.as_bytes());
    let mut output = manifest.into_bytes();
    for (_, bytes) in files {
        output.try_reserve(bytes.len()).map_err(|e| e.to_string())?;
        output.extend_from_slice(&bytes);
    }
    verify(&output, version, &id)?;
    Ok((output, id))
}

pub fn verify<'a>(bytes: &'a [u8], version: &str, expected: &str) -> Result<Payload<'a>, String> {
    let end = bytes.windows(2).position(|pair| pair == b"\n\n").ok_or("Missing resource manifest")?;
    let (manifest, mut data) = bytes.split_at(end + 2);
    let id = digest(manifest);
    if id != expected {
        return Err("Resource manifest SHA-256 mismatch".into());
    }
    let mut lines = std::str::from_utf8(&manifest[..end]).map_err(|e| e.to_string())?.split('\n');
    let shell = lines.next().ok_or("Missing shell version")?;
    if shell != version || shell.is_empty() {
        return Err(format!("Wrong resource version {shell}, expected {version}"));
    }
    let mut paths = BTreeSet::new();
    let mut previous = "";
    let mut files = Vec::new();
    let mut index = None;
    for row in lines {
        let (path, rest) = row.split_once('\t').ok_or("Missing resource size")?;
        let (size, hash) = rest.split_once('\t').ok_or("Missing SHA-256")?;
        if path <= previous || !allowed(path) || !paths.insert(path.to_uppercase()) {
            return Err(format!("Invalid or duplicate resource: {path}"));
        }
        previous = path;
        let len = size.parse::<usize>().map_err(|e| format!("{path}: {e}"))?;
        if len == 0 || len.to_string() != size {
            return Err(format!("Invalid size for {path}"));
        }
        let (content, tail) = data.split_at_checked(len).ok_or_else(|| format!("Truncated {path}"))?;
        if digest(content) != hash {
            return Err(format!("SHA-256 mismatch: {path}"));
        }
        data = tail;
        if path == INDEX {
            index = Some(std::str::from_utf8(content).map_err(|e| format!("{path}: {e}"))?);
        }
        files.push((path, content));
    }
    if !data.is_empty() {
        return Err("Trailing resource data".into());
    }
    for name in LIBRARIES {
        if !paths.contains(&format!("{RUNTIME}{name}").to_uppercase()) {
            return Err(format!("Missing {name}"));
        }
    }
    let html = index.ok_or("Missing frontend/dist/index.html")?;
    let mut entry = false;
    for attribute in ["src=\"", "href=\""] {
        for value in html.split(attribute).skip(1) {
            let (url, _) = value.split_once('"').ok_or("Invalid index.html")?;
            if attribute == "href=\"" && url.starts_with("https://") {
                continue;
            }
            let local = url.trim_start_matches("./").trim_start_matches('/');
            let path = format!("frontend/dist/{local}");
            if !files.iter().any(|(name, _)| *name == path) {
                return Err(format!("Missing UI resource: {url}"));
            }
            entry |= attribute == "src=\"" && local.ends_with(".js");
        }
    }
    if !html.contains("id=\"root\"") || !entry {
        return Err("Invalid Speech Studio index.html".into());
    }
    let mut referenced = BTreeSet::from([INDEX]);
    let mut sources = vec![html];
    while let Some(source) = sources.pop() {
        for &(path, content) in &files {
            let Some(asset) = path.strip_prefix("frontend/dist/") else { continue };
            if referenced.contains(path) || !source.contains(asset.rsplit('/').next().unwrap()) {
                continue;
            }
            referenced.insert(path);
            if asset.ends_with(".js") || asset.ends_with(".css") {
                sources.push(std::str::from_utf8(content).map_err(|e| format!("{path}: {e}"))?);
            }
        }
    }
    for &(path, _) in &files {
        if !path.starts_with(RUNTIME) && !referenced.contains(path) {
            return Err(format!("Unreferenced UI file: {path}"));
        }
    }
    Ok(Payload { version: shell, id, files })
}

#[cfg(test)]
pub fn fixture() -> Vec<(String, Vec<u8>)> {
    let mut files = vec![
        (INDEX.to_owned(), br#"<div id="root"></div><script src="./assets/main-aB012_34.js"></script>"#.to_vec()),
        ("frontend/dist/assets/main-aB012_34.js".into(), "run('звук-aB012_34.png')".as_bytes().to_vec()),
        ("frontend/dist/assets/звук-aB012_34.png".into(), vec![0xff, 0, 1]),
    ];
    files.extend(LIBRARIES.map(|name| (format!("{RUNTIME}{name}"), vec![0, 128, 255])));
    files
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_binary_round_trip_and_identity() {
        let mut files = fixture();
        let (bytes, id) = pack("1", files.clone()).unwrap();
        files.reverse();
        assert_eq!(pack("1", files.clone()).unwrap(), (bytes.clone(), id.clone()));
        assert_ne!(pack("2", files).unwrap().1, id);
        let payload = verify(&bytes, "1", &id).unwrap();
        assert!(payload.files.iter().any(|(p, b)| p.contains("звук") && *b == [255, 0, 1]));
        assert!(verify(&bytes, "2", &id).is_err());
        for end in 0..bytes.len() {
            assert!(verify(&bytes[..end], "1", &id).is_err());
        }
        let mut bad = bytes.clone();
        bad.push(0);
        assert!(verify(&bad, "1", &id).is_err());
        for i in [0, 10, bytes.len() - 1] {
            let mut bad = bytes.clone();
            bad[i] ^= 1;
            assert!(verify(&bad, "1", &id).is_err());
        }
        let overflow = b"1\nfrontend/dist/index.html\t18446744073709551616\tx\n\n";
        assert!(verify(overflow, "1", &digest(overflow)).is_err());
    }

    #[test]
    fn rejects_unsafe_names_duplicates_or_incomplete_ui_and_kit() {
        for path in [INDEX, "frontend/dist/assets/ЗВУК-aB012_34.png", "frontend\\dist\\index.html",
            "/index.html", "C:/index.html", "frontend/dist/../index.html", "frontend/dist/index.html:key",
            "models/active.json", "models/higgs-engine/extra.dll", "frontend/dist/assets/.env",
            "frontend/dist/assets/draft.js", "frontend/dist/assets/draft-abcdefgh.js", "frontend/dist/key.pem"] {
            let mut files = fixture();
            files.push((path.into(), vec![1]));
            assert!(pack("1", files).is_err(), "{path}");
        }
        for part in ["..", "CON", "lpt1.js", "nul .txt", "PRN.", "COM²", "x ", "A:B"] {
            assert!(!valid_component(part));
        }
        for i in [0, 1, 3] {
            let mut files = fixture();
            files.remove(i);
            assert!(pack("1", files).is_err());
        }
        let mut files = fixture();
        files[0].1 = b"not an application".to_vec();
        assert!(pack("1", files).is_err());
    }
}
