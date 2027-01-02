use super::{cancelled, DlError};
use reqwest::header::{HeaderMap, HeaderValue, AUTHORIZATION};
use std::sync::OnceLock;
use xet::xet_session::{XetDownloadStreamGroup, XetFileInfo, XetSession, XetSessionBuilder};

type Credentials = fn(bool) -> Option<String>;
static KEYS: OnceLock<Credentials> = OnceLock::new();
pub fn set_hf_credentials(provider: Credentials) {
    let _ = KEYS.set(provider);
}
fn host(url: &str) -> Option<bool> {
    if url.starts_with("https://huggingface.co/") {
        Some(false)
    } else if url.starts_with("https://hf-mirror.com/") {
        Some(true)
    } else {
        None
    }
}
pub(super) fn key(url: &str) -> Option<String> {
    let mirror = host(url)?;
    if let Some(provider) = KEYS.get() {
        return provider(mirror);
    }
    if mirror {
        None
    } else {
        std::env::var("HF_TOKEN").ok().filter(|v| !v.is_empty())
    }
}

pub(super) struct Transfer {
    group: XetDownloadStreamGroup,
    hash: String,
    size: u64,
}
fn network<T>(_: T) -> DlError {
    DlError::new("network", "Hugging Face Xet: transfer failed")
}
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Access {
    access_token: String,
    exp: u64,
    cas_url: String,
}

pub(super) fn connect(url: &str, size: u64) -> Result<Option<Transfer>, DlError> {
    connect_with(url, size, true)
}

/// Public, revision-pinned assets: no user key, no implicit choice of mirror.
/// Returns false when there is no Xet object for this URL.
pub fn stream_public_xet(
    url: &str, size: u64, start: u64, stop: &dyn Fn() -> bool,
    write: impl FnMut(&[u8]) -> Result<(), DlError>,
) -> Result<bool, DlError> {
    if stop() { return Err(cancelled()); }
    if start >= size { return Ok(false); }
    let Some(transfer) = connect_with(url, size, false)? else { return Ok(false); };
    transfer.read(start..size, stop, write)?;
    Ok(true)
}

fn repository(repo: &str) -> (&str, &str) {
    if let Some(id) = repo.strip_prefix("datasets/") { ("datasets", id) }
    else if let Some(id) = repo.strip_prefix("spaces/") { ("spaces", id) }
    else { ("models", repo) }
}

fn connect_with(url: &str, size: u64, credentials: bool) -> Result<Option<Transfer>, DlError> {
    #[cfg(test)]
    if super::TEST_TRANSPORT.with(|slot| slot.borrow().is_some()) {
        return Ok(None);
    }
    let Some(mirror) = host(url) else {
        return Ok(None);
    };
    let base = if mirror {
        super::HF_MIRROR_ORIGIN
    } else {
        "https://huggingface.co"
    };
    let Some((repo, path)) = url[base.len() + 1..].split_once("/resolve/") else {
        return Ok(None);
    };
    let Some((rev, _)) = path.split_once('/') else {
        return Ok(None);
    };
    let mut headers = HeaderMap::new();
    if let Some(token) = credentials.then(|| key(url)).flatten() {
        let mut value = HeaderValue::from_str(&format!("Bearer {token}")).map_err(network)?;
        value.set_sensitive(true);
        headers.insert(AUTHORIZATION, value);
    }
    let client = reqwest::blocking::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(25))
        .build()
        .map_err(network)?;
    let head = client
        .head(url)
        .headers(headers.clone())
        .send()
        .map_err(network)?;
    if mirror
        && head
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v == format!("https://huggingface.co/{}", &url[base.len() + 1..]))
    {
        return connect_with(
            &format!("https://huggingface.co/{}", &url[base.len() + 1..]),
            size, credentials,
        );
    }
    let Some(hash) = head
        .headers()
        .get("x-xet-hash")
        .and_then(|h| h.to_str().ok())
    else {
        return Ok(None);
    };
    if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(network(()));
    }
    let (kind, id) = repository(repo);
    let token_url = format!("{base}/api/{kind}/{id}/xet-read-token/{rev}");
    let response = client
        .get(&token_url)
        .headers(headers.clone())
        .send()
        .and_then(|r| r.error_for_status())
        .map_err(network)?;
    let auth: Access =
        serde_json::from_slice(&response.bytes().map_err(network)?).map_err(network)?;
    if !matches!(
        auth.cas_url.trim_end_matches('/'),
        "https://cas-server.xethub.hf.co" | "https://cas-server.hf.co"
    ) {
        return Err(network(()));
    }
    static SESSION: OnceLock<Result<XetSession, ()>> = OnceLock::new();
    let session = SESSION
        .get_or_init(|| XetSessionBuilder::new().build().map_err(|_| ()))
        .as_ref()
        .map_err(network)?;
    let group = session
        .new_download_stream_group()
        .map_err(network)?
        .with_endpoint(auth.cas_url)
        .with_token_info(auth.access_token, auth.exp)
        .with_token_refresh_url(token_url, headers)
        .build_blocking()
        .map_err(network)?;
    Ok(Some(Transfer {
        group,
        hash: hash.to_owned(),
        size,
    }))
}
impl Transfer {
    pub(super) fn read(
        &self,
        range: std::ops::Range<u64>,
        stop: &dyn Fn() -> bool,
        mut write: impl FnMut(&[u8]) -> Result<(), DlError>,
    ) -> Result<(), DlError> {
        let mut remaining = range.end - range.start;
        let mut stream = self
            .group
            .download_stream_blocking(XetFileInfo::new(self.hash.clone(), self.size), Some(range))
            .map_err(network)?;
        stream.start();
        while let Some(bytes) = stream.blocking_next().map_err(network)? {
            if stop() {
                stream.cancel();
                return Err(cancelled());
            }
            remaining = remaining
                .checked_sub(bytes.len() as u64)
                .ok_or_else(|| network(()))?;
            write(&bytes)?;
        }
        if remaining != 0 {
            return Err(network(()));
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repo_scopes() {
        assert_eq!(repository("org/model"), ("models","org/model"));
        assert_eq!(repository("datasets/org/set"), ("datasets","org/set"));
        assert_eq!(repository("spaces/org/demo"), ("spaces","org/demo"));
    }
    #[test]
    fn token_scope() {
        assert_eq!(host("https://hf-mirror.com/a"), Some(true));
        assert_eq!(host("https://huggingface.co/a"), Some(false));
        for url in [
            "https://hf-mirror.com.example/a",
            "http://hf-mirror.com/a",
            "https://huggingface.co@fake.example/a",
        ] {
            assert_eq!(host(url), None)
        }
    }
}
