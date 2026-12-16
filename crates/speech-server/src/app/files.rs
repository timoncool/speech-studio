#[cfg(windows)]
use crate::platform::process_group;
use axum::{response::Response, Json};
use serde_json::{json, Value};
use std::path::Path;

#[cfg(test)]
mod tests;

/// Ask for a local model or adapter file.
pub(super) async fn pick_file() -> Result<Json<Value>, (axum::http::StatusCode, String)> {
    let file = tokio::task::spawn_blocking(|| {
        rfd::FileDialog::new()
            .set_title(t!("higgs-merge-pick-file"))
            .add_filter(t!("higgs-merge-file-filter"), &["gguf", "safetensors"])
            .pick_file()
    }).await.map_err(|e| (axum::http::StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "file": file.map(|p| p.to_string_lossy().into_owned()) })))
}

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

/// The same picker serves input folders (LoRA and Listening) and export destinations.
pub(super) async fn pick_folder() -> Result<Json<Value>, (axum::http::StatusCode, String)> {
    let dir = tokio::task::spawn_blocking(|| rfd::FileDialog::new().set_title(t!("common-pick-folder")).pick_folder())
        .await
        .map_err(|e| (axum::http::StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!({ "dir": dir.map(|d| d.to_string_lossy().into_owned()) })))
}

/// Открыть проводник/файловый менеджер с ВЫДЕЛЕННЫМ файлом (не плеер). Windows: explorer /select.
pub(crate) fn reveal_in_explorer(path: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        process_group::detach_from_group(&mut std::process::Command::new("explorer.exe"))
            .raw_arg(explorer_selection(path))
            .spawn().map(|_| ())
    }
    #[cfg(target_os = "macos")]
    {
        dub_core::proc::host_command("open").arg("-R").arg(path).spawn().map(|_| ())
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        open_folder(path.parent().unwrap_or_else(|| Path::new(".")))
    }
}

#[cfg(windows)]
fn explorer_selection(path: &Path) -> std::ffi::OsString {
    // Explorer parses commas before it interprets path quotes.
    let mut argument = std::ffi::OsString::from("/select,\"");
    argument.push(path);
    argument.push("\"");
    argument
}

#[cfg(all(test, windows))]
#[test]
fn explorer_gets_the_switch_and_a_separately_quoted_export_path() {
    let path = Path::new(r"F:\Speech Studio\exports\Медвежонок, и рассвет.mp3");
    assert_eq!(explorer_selection(path), r#"/select,"F:\Speech Studio\exports\Медвежонок, и рассвет.mp3""#);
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
