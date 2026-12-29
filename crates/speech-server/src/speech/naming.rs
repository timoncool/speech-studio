//! Pure rules for project asset names and export templates.

pub(crate) fn safe_file(name: &str) -> bool {
    !name.is_empty() && !name.contains(['/', '\\']) && !name.contains("..")
}

const EXPORT_ID_PREFIX: &str = "@export-";
const EXPORT_COMPONENT_BYTES: usize = 255;
const EXPORT_SUBFOLDER_DEPTH: usize = 32;
const EXPORT_SUBFOLDER_BYTES: usize = 1024;
const EXPORT_PATH_DEPTH: usize = 64;

fn reserved_export_stem(name: &str) -> String {
    name.split('.').next().unwrap_or_default().trim_end_matches([' ', '.']).to_ascii_uppercase()
}

/// Windows device names are reserved with or without an extension.
pub(crate) fn is_windows_reserved_name(name: &str) -> bool {
    let stem = reserved_export_stem(name);
    matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
            | "COM1" | "COM2" | "COM3" | "COM4" | "COM5" | "COM6" | "COM7" | "COM8" | "COM9"
            | "LPT1" | "LPT2" | "LPT3" | "LPT4" | "LPT5" | "LPT6" | "LPT7" | "LPT8" | "LPT9"
    ) || matches!(
        stem.as_str(),
        "COM¹" | "COM²" | "COM³" | "LPT¹" | "LPT²" | "LPT³"
    )
}

fn safe_export_component(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= EXPORT_COMPONENT_BYTES
        && name.trim() == name
        && name != "."
        && name != ".."
        && !name.chars().any(|ch| matches!(ch, '/' | '\\' | '\0' | '<' | '>' | ':' | '"' | '|' | '?' | '*'))
        && !name.chars().any(char::is_control)
        && !name.ends_with(['.', ' '])
        && !name.contains("..")
        && !is_windows_reserved_name(name)
}

/// A relative subfolder below a project's `exports` directory, split into validated components.
pub(crate) fn export_subfolder(raw: &str) -> Result<Vec<String>, String> {
    if raw.is_empty() || raw.len() > EXPORT_SUBFOLDER_BYTES {
        return Err("export subfolder must be a non-empty relative path".into());
    }
    if raw.starts_with(['/', '\\']) || raw.ends_with(['/', '\\']) || std::path::Path::new(raw).is_absolute() {
        return Err(format!("export subfolder must be relative: {raw}"));
    }
    let parts: Vec<&str> = raw.split(['/', '\\']).collect();
    if parts.is_empty() || parts.len() > EXPORT_SUBFOLDER_DEPTH {
        return Err(format!("export subfolder has too many components: {raw}"));
    }
    let mut out = Vec::with_capacity(parts.len());
    for part in parts {
        if !safe_export_component(part) {
            return Err(format!("unsafe export subfolder component: {part}"));
        }
        out.push(part.to_string());
    }
    Ok(out)
}

fn push_hex(out: &mut String, bytes: &[u8]) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for &byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// A one-segment export identifier for a flat file or an encoded nested path.
pub(crate) fn export_id(parts: &[String]) -> Result<String, String> {
    if parts.is_empty() || parts.len() > EXPORT_PATH_DEPTH {
        return Err("export path has no valid components".into());
    }
    if parts.len() == 1 {
        return (safe_file(&parts[0]) && !is_encoded_export_id(&parts[0]))
            .then(|| parts[0].clone())
            .ok_or_else(|| format!("unsafe export path component: {}", parts[0]));
    }
    for part in parts {
        if !safe_export_component(part) {
            return Err(format!("unsafe export path component: {part}"));
        }
    }
    let raw = parts.join("/");
    let mut id = String::with_capacity(EXPORT_ID_PREFIX.len() + raw.len() * 2);
    id.push_str(EXPORT_ID_PREFIX);
    push_hex(&mut id, raw.as_bytes());
    Ok(id)
}

pub(crate) fn is_encoded_export_id(id: &str) -> bool {
    id.starts_with(EXPORT_ID_PREFIX)
}

/// Resolves a legacy flat file name or a generated nested identifier to validated path components.
pub(crate) fn resolve_export_id(id: &str) -> Result<Vec<String>, String> {
    if let Some(encoded) = id.strip_prefix(EXPORT_ID_PREFIX) {
        if encoded.is_empty() || encoded.len() % 2 != 0 {
            return Err(format!("invalid export identifier: {id}"));
        }
        let mut bytes = Vec::with_capacity(encoded.len() / 2);
        let raw = encoded.as_bytes();
        for pair in raw.chunks_exact(2) {
            let high = hex_nibble(pair[0]).ok_or_else(|| format!("invalid export identifier: {id}"))?;
            let low = hex_nibble(pair[1]).ok_or_else(|| format!("invalid export identifier: {id}"))?;
            bytes.push((high << 4) | low);
        }
        let decoded = String::from_utf8(bytes).map_err(|_| format!("invalid export identifier: {id}"))?;
        let parts: Vec<String> = decoded.split('/').map(str::to_string).collect();
        if parts.len() < 2 || parts.len() > EXPORT_PATH_DEPTH || parts.iter().any(|part| !safe_export_component(part)) {
            return Err(format!("invalid export identifier: {id}"));
        }
        return Ok(parts);
    }
    if !safe_file(id) {
        return Err(format!("invalid export identifier: {id}"));
    }
    Ok(vec![id.to_string()])
}

/// What a file name template of the export may name: `{project}`, `{chapter}`, `{n}` (the file's number), `{date}`.
pub const EXPORT_NAME_KEYS: [&str; 4] = ["project", "chapter", "n", "date"];
/// What a file name template of the per-block export may name besides those: `{speaker}`, `{text}` (its start or
/// note), `{block}` (its id).
pub const CLIP_NAME_KEYS: [&str; 7] = ["project", "chapter", "n", "date", "speaker", "text", "block"];

pub(crate) fn sequence_width(key: &str) -> Option<usize> {
    let digits = key.strip_prefix('n')?;
    if !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|width| (1..=20).contains(width))
}

/// The keys of a file name template. Allowing `n` also allows explicit widths such as `n3`.
pub fn name_keys<'a>(template: &'a str, allowed: &[&str]) -> Result<Vec<&'a str>, String> {
    let mut keys = Vec::new();
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        let close = rest[open..].find('}').ok_or_else(|| format!("{template}: a {{ is not closed"))? + open;
        let key = &rest[open + 1..close];
        if !allowed.contains(&key) && !(allowed.contains(&"n") && sequence_width(key).is_some()) {
            return Err(format!(
                "{template}: no {{{key}}}; a name may use {}",
                allowed.iter().map(|k| format!("{{{k}}}")).collect::<Vec<_>>().join(", ")
            ));
        }
        keys.push(key);
        rest = &rest[close + 1..];
    }
    Ok(keys)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_ids_are_one_safe_segment_and_round_trip() {
        let parts = vec![
            "Nested".to_string(),
            "Диктор 2, Intro.part".to_string(),
            "Готово.wav".to_string(),
        ];
        let id = export_id(&parts).unwrap();
        assert!(safe_file(&id));
        assert!(!id.contains(['/', '\\']));
        assert_eq!(resolve_export_id(&id).unwrap(), parts);

        assert_eq!(resolve_export_id("edit.wav").unwrap(), vec!["edit.wav".to_string()]);
        assert_eq!(export_id(&["edit.wav".to_string()]).unwrap(), "edit.wav");
    }

    #[test]
    fn subfolders_reject_traversal_absolute_and_windows_device_names() {
        for raw in ["", " ", ".", "..", "../out", "a/../b", "/tmp", "\\server\\share", "C:\\out", "a//b", "a/"] {
            assert!(export_subfolder(raw).is_err(), "{raw}");
        }
        for raw in ["Nested", "Nested/Set", r"Nested\Set"] {
            assert!(export_subfolder(raw).is_ok(), "{raw}");
        }
        for name in ["CON", "con.txt", "PRN", "AUX", "NUL", "COM1", "LPT9", "COM¹"] {
            assert!(is_windows_reserved_name(name), "{name}");
            assert!(!safe_export_component(name), "{name}");
            assert!(export_subfolder(name).is_err(), "{name}");
        }
    }

    #[test]
    fn encoded_ids_reject_truncation_and_traversal() {
        assert!(resolve_export_id("@export-").is_err());
        assert!(resolve_export_id("@export-2e2e").is_err());
        assert!(resolve_export_id("@export-2e2e2f6576696c").is_err());
        assert!(resolve_export_id("../outside.wav").is_err());
        assert!(resolve_export_id("a/b.wav").is_err());
    }

    #[test]
    fn name_keys_accept_declared_keys_and_sequence_widths() {
        assert_eq!(name_keys("{project} {chapter} {n3} {date}", &EXPORT_NAME_KEYS).unwrap(),
            vec!["project", "chapter", "n3", "date"]);
        assert_eq!(name_keys("{speaker} {text} {block}", &CLIP_NAME_KEYS).unwrap(), vec!["speaker", "text", "block"]);
        assert!(name_keys("{speaker}", &EXPORT_NAME_KEYS).is_err());
        assert!(name_keys("{n0}", &EXPORT_NAME_KEYS).is_err());
        assert!(name_keys("{n21}", &EXPORT_NAME_KEYS).is_err());
        assert!(name_keys("{project", &EXPORT_NAME_KEYS).is_err());
    }
}
