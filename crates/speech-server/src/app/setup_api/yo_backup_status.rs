use crate::model_storage::{linked, reading_root};
use serde_json::{json, Value};
use std::{fs, io, path::Path};

pub(super) fn status(repo: &Path, models: &Path) -> Value {
    match inspect(repo, models) {
        Ok(info) => info,
        Err(_) => json!({"unavailable": true}),
    }
}

fn inspect(repo: &Path, models: &Path) -> anyhow::Result<Value> {
    let root = match fs::symlink_metadata(models) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => std::path::absolute(models)?,
        Err(e) => return Err(e.into()),
        Ok(_) => reading_root(repo, models)?,
    };
    #[cfg(windows)]
    let root = match root.components().next() {
        Some(std::path::Component::Prefix(prefix))
            if matches!(prefix.kind(), std::path::Prefix::VerbatimDisk(_)) =>
                std::path::PathBuf::from(root.to_string_lossy().trim_start_matches(r"\\?\")),
        _ => root,
    };
    let folder = root.join("ruaccent-backups");
    let count = match fs::symlink_metadata(&folder) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Some(0),
        Ok(meta) if meta.is_dir() && !linked(&meta) => count_backups(&folder).ok(),
        _ => None,
    };
    Ok(json!({
        "userPath": root.join("ruaccent/user/yo_words.json.gz"),
        "folder": folder,
        "count": count,
    }))
}

fn count_backups(folder: &Path) -> io::Result<usize> {
    let mut count = 0;
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(id) = name.to_str()
            .and_then(|s| s.strip_prefix("yo_words."))
            .and_then(|s| s.strip_suffix(".json.gz")) else { continue };
        if id.len() != 32 || !id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            continue;
        }
        let meta = fs::symlink_metadata(entry.path())?;
        if meta.is_file() && !linked(&meta) {
            count += 1;
        }
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAME: &str = "yo_words.0123456789abcdef0123456789abcdef.json.gz";

    #[test]
    fn uses_active_library_before_install_and_counts_only_transaction_files() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path();
        let models = repo.join("moved library");
        let folder = models.join("ruaccent-backups");
        let before = status(repo, &models);
        assert_eq!(before["count"], 0);
        assert!(!models.exists());
        fs::create_dir_all(&folder).unwrap();
        for name in [NAME.to_owned(), NAME.replace('a', "b"), NAME.replace('a', "x"),
            NAME.replace('a', ""), format!("{NAME}.tmp"), "yo_words.json.gz".into()] {
            fs::write(folder.join(name), b"").unwrap();
        }
        fs::create_dir(folder.join(NAME.replace('a', "c"))).unwrap();
        let info = status(repo, &models);
        assert_eq!(info["count"], 2);
        assert_eq!(fs::canonicalize(info["folder"].as_str().unwrap()).unwrap(), folder.canonicalize().unwrap());
        assert_eq!(Path::new(info["userPath"].as_str().unwrap()),
            Path::new(info["folder"].as_str().unwrap()).parent().unwrap().join("ruaccent/user/yo_words.json.gz"));
    }

    #[cfg(unix)]
    #[test]
    fn never_follows_backup_links() {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path();
        let folder = repo.join("ruaccent-backups");
        fs::write(repo.join(NAME), b"").unwrap();
        symlink(repo, &folder).unwrap();
        assert_eq!(status(repo, repo)["count"], Value::Null);
        fs::remove_file(&folder).unwrap();
        fs::create_dir(&folder).unwrap();
        symlink(repo.join(NAME), folder.join(NAME)).unwrap();
        assert_eq!(status(repo, repo)["count"], 0);
    }
}
