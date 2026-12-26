use crate::platform::process_group;
use axum::{response::Response, Json};
use serde_json::{json, Value};
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::Path;
use std::process::Command;

#[cfg(test)]
mod tests;

/// Открыть каталог в проводнике (без выделения файла).
pub(crate) fn open_folder(dir: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    let cmd = "explorer.exe";
    #[cfg(target_os = "macos")]
    let cmd = "open";
    #[cfg(all(not(windows), not(target_os = "macos")))]
    let cmd = "xdg-open";
    dub_core::proc::host_command(cmd).arg(dir).spawn().map(|_| ())
}

/// POST /pick-folder — нативный диалог выбора папки (rfd). Возвращает {dir} или {dir:null} при отмене.
/// Для batch-экспорта: юзер выбирает ОДНУ папку назначения, дальше save-output кладёт туда все файлы.
pub(super) async fn pick_folder() -> Json<Value> {
    let dir = tokio::task::spawn_blocking(|| rfd::FileDialog::new().set_title(t!("export-pick-folder")).pick_folder())
        .await
        .ok()
        .flatten();
    Json(json!({ "dir": dir.map(|d| d.to_string_lossy().into_owned()) }))
}

fn explorer_path(path: &OsStr) -> OsString {
    let Some(rest) = path.as_encoded_bytes().strip_prefix(br"\\?\") else {
        return path.to_owned();
    };
    let (mut plain, suffix) = if rest.get(..4).is_some_and(|s| s.eq_ignore_ascii_case(br"UNC\")) {
        (OsString::from(r"\\"), &rest[4..])
    } else {
        (OsString::new(), rest)
    };
    // SAFETY: the suffix is from this OsStr, split immediately after an ASCII backslash.
    plain.push(unsafe { OsStr::from_encoded_bytes_unchecked(suffix) });
    plain
}

fn reveal_command(os: &str, path: &Path) -> io::Result<Command> {
    match os {
        "windows" => {
            let mut command = Command::new("explorer.exe");
            process_group::detach_from_group(&mut command).arg("/select,").arg(explorer_path(path.as_os_str()));
            Ok(command)
        }
        "macos" => {
            let mut command = dub_core::proc::host_command("open");
            command.arg("-R").arg(path);
            Ok(command)
        }
        _ => {
            let parent = path.parent().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing parent directory"))?;
            let mut command = dub_core::proc::host_command("xdg-open");
            command.arg(parent);
            Ok(command)
        }
    }
}

#[cfg(test)]
tokio::task_local! {
    pub(crate) static REVEAL_SPAWN: std::sync::Arc<dyn Fn(Command) -> io::Result<()> + Send + Sync>;
}

pub(crate) fn file_revealer() -> impl FnOnce(&Path) -> io::Result<()> {
    #[cfg(test)]
    let spawn = REVEAL_SPAWN.with(Clone::clone);
    #[cfg(not(test))]
    let spawn = |mut command: Command| command.spawn().map(|_| ());
    move |path| spawn(reveal_command(std::env::consts::OS, path)?)
}

pub(crate) fn reveal_in_explorer(path: String) {
    let reveal = file_revealer();
    tokio::task::spawn_blocking(move || {
        if let Err(error) = reveal(Path::new(&path)) {
            tracing::warn!("Could not reveal report: {error}");
        }
    });
}

#[cfg(test)]
mod reveal_tests {
    use super::*;

    #[test]
    fn explorer_selects_drive_and_unc_paths() {
        for (input, plain) in [
            (r"C:\My exports", r"C:\My exports"),
            (r"\\?\C:\My exports", r"C:\My exports"),
            (r"\\server\share\exports", r"\\server\share\exports"),
            (r"\\?\UNC\server\share\exports", r"\\server\share\exports"),
        ] {
            let path = format!(r"{input}\Диктор 2, Intro.part.wav");
            let expected = format!(r"{plain}\Диктор 2, Intro.part.wav");
            let command = reveal_command("windows", Path::new(&path)).unwrap();
            assert_eq!(command.get_program(), "explorer.exe");
            assert_eq!(command.get_args().collect::<Vec<_>>(), ["/select,", expected.as_str()]);
        }
    }

    #[test]
    fn finder_reveals_file_and_linux_opens_directory() {
        let path = Path::new("/tmp/My exports/Диктор 2, Intro.part.wav");
        let finder = reveal_command("macos", path).unwrap();
        assert_eq!(finder.get_program(), "open");
        assert_eq!(finder.get_args().collect::<Vec<_>>(), [OsStr::new("-R"), path.as_os_str()]);
        let linux = reveal_command("linux", path).unwrap();
        assert_eq!(linux.get_program(), "xdg-open");
        assert_eq!(linux.get_args().collect::<Vec<_>>(), ["/tmp/My exports"]);
    }
}

/// Отдать файл с поддержкой Range (для <video> seek). Используем tower-http ServeFile — он
/// корректно обрабатывает Range/If-Range/Content-Range. dl -> Content-Disposition attachment.
pub(crate) async fn serve_file_range(path: &Path, req: axum::http::Request<axum::body::Body>, download_name: Option<String>) -> Response {
    use tower::ServiceExt;
    use tower_http::services::ServeFile;
    let svc = ServeFile::new(path);
    // `ServeFile::oneshot` answers a file or a 404 itself: its error type is `Infallible`, so there is nothing to map.
    let mut resp = match svc.oneshot(req).await {
        Ok(resp) => resp,
        Err(never) => match never {},
    };
    if let Some(name) = download_name {
        // RFC 6266: filename — ASCII для старых клиентов, filename* — настоящее имя в UTF-8.
        let ascii: String = name
            .chars()
            .map(|c| {
                if c.is_ascii_graphic() && c != '"' && c != '\\' || c == ' ' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let utf8 = percent_encoding::utf8_percent_encode(&name, percent_encoding::NON_ALPHANUMERIC);
        if let Ok(v) = axum::http::HeaderValue::from_str(&format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{utf8}")) {
            resp.headers_mut().insert(axum::http::header::CONTENT_DISPOSITION, v);
        }
    }
    resp.map(axum::body::Body::new)
}
