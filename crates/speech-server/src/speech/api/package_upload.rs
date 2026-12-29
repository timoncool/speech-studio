use super::{joined, refuse, Response, StatusCode};
use axum::body::Body;
use axum::extract::{FromRequest, Multipart, Request};
use futures_util::StreamExt;
use std::fs::File;
use std::io;
use tokio::io::{AsyncSeekExt, AsyncWriteExt, BufWriter};
use tokio_stream::wrappers::ReceiverStream;

#[cfg(test)]
pub(super) use tests::Probe;

const CHUNK: usize = 32 * 1024;

fn bad_request(reason: impl ToString) -> Response {
    refuse(StatusCode::BAD_REQUEST, "bad_request", reason.to_string())
}

fn io_error(error: io::Error) -> Response {
    // A tempfile creation error can include the private path.
    let detail = match error.raw_os_error() {
        Some(code) => io::Error::from_raw_os_error(code).to_string(),
        None => error.kind().to_string(),
    };
    refuse(StatusCode::INTERNAL_SERVER_ERROR, "io_error", detail)
}

pub(super) async fn receive(request: Request) -> Result<File, Response> {
    let (parts, body) = request.into_parts();
    #[cfg(test)]
    let probe = parts.extensions.get::<Probe>().cloned();
    #[cfg(test)]
    let feed_probe = probe.clone();
    #[cfg(test)]
    let file_probe = probe.clone();

    // Multipart drains all immediately ready frames into its buffer and stops at
    // the closing delimiter, not HTTP EOF. Poll both sides in this request task
    // with just one ready frame, and require a clean EOF even after that delimiter.
    let (tx, rx) = tokio::sync::mpsc::channel::<axum::body::Bytes>(1);
    let input = Body::from_stream(ReceiverStream::new(rx).map(Ok::<_, std::convert::Infallible>));
    let mut multipart = Multipart::from_request(Request::from_parts(parts, input), &())
        .await.map_err(bad_request)?;
    let feed = async move {
        let mut stream = body.into_data_stream();
        let mut parser = Some(tx);
        let mut tail = [0; 4];
        while let Some(frame) = stream.next().await {
            let mut frame = frame.map_err(bad_request)?;
            while !frame.is_empty() {
                let chunk = frame.split_to(CHUNK.min(frame.len()));
                let keep = chunk.len().min(tail.len());
                tail.rotate_left(keep);
                tail[4 - keep..].copy_from_slice(&chunk[chunk.len() - keep..]);
                #[cfg(test)]
                if let Some(probe) = &feed_probe {
                    probe.received(chunk.len());
                }
                if let Some(sender) = &parser {
                    if sender.send(chunk).await.is_err() {
                        // Multipart has returned its own result; still check the transport.
                        parser = None;
                    }
                }
            }
        }
        if !tail.ends_with(b"--") && &tail != b"--\r\n" {
            return Err(bad_request("incomplete multipart ending"));
        }
        Ok(())
    };
    let save = async {
        let mut field = multipart.next_field().await.map_err(bad_request)?
            .ok_or_else(|| bad_request("no file"))?;
        if field.name() != Some("file") {
            return Err(bad_request("expected file"));
        }
        let file = joined(tokio::task::spawn_blocking(move || {
            #[cfg(test)]
            if let Some(probe) = &file_probe {
                return probe.open();
            }
            tempfile::tempfile()
        }).await)?.map_err(io_error)?;
        let mut file = BufWriter::with_capacity(CHUNK, tokio::fs::File::from_std(file));
        let written = async {
            let mut size = 0u64;
            while let Some(chunk) = field.chunk().await.map_err(bad_request)? {
                size = size.checked_add(chunk.len() as u64).ok_or_else(|| bad_request("file size overflow"))?;
                file.write_all(&chunk).await.map_err(io_error)?;
                #[cfg(test)]
                if let Some(probe) = &probe {
                    probe.written(chunk.len());
                }
            }
            file.flush().await.map_err(io_error)?;
            Ok::<_, Response>(size)
        }.await;
        // A failed multipart read can leave a Tokio write in flight. Drain
        // that operation before returning, including on a malformed upload.
        let mut file = file.into_inner();
        let size = match written {
            Ok(size) => size,
            Err(error) => {
                drop(file.into_std().await);
                return Err(error);
            }
        };
        drop(field);
        if multipart.next_field().await.map_err(bad_request)?.is_some() {
            return Err(bad_request("expected only one file"));
        }
        drop(multipart);
        if size == 0 {
            return Err(bad_request("empty file"));
        }
        #[cfg(test)]
        if probe.as_ref().is_some_and(|probe| probe.truncate) {
            file.set_len(0).await.map_err(io_error)?;
        }
        if file.metadata().await.map_err(io_error)?.len() != size {
            return Err(io_error(io::ErrorKind::WriteZero.into()));
        }
        file.rewind().await.map_err(io_error)?;
        let file = file.into_std().await;
        #[cfg(test)]
        if let Some(probe) = &probe {
            probe.ready.notify_one();
        }
        Ok(file)
    };
    // A failed feed closes the parser channel. Wait for its consumer rather
    // than detaching a blocking tempfile open or write. A parser refusal can
    // still return immediately without waiting for more network data.
    tokio::pin!(feed, save);
    tokio::select! {
        received = &mut feed => {
            let file = save.await;
            received?;
            file
        }
        saved = &mut save => {
            let file = saved?;
            feed.await?;
            Ok(file)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::speech::{api, package, project};
    use crate::AppState;
    use axum::body::{to_bytes, Bytes};
    use axum::http::header;
    use axum::{routing::post, Extension, Router};
    use serde_json::{json, Value};
    use std::fs;
    use std::io::Seek;
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    use std::sync::Arc;
    use tower::ServiceExt;

    const START: &[u8] = b"--studio\r\nContent-Disposition: form-data; name=\"file\"; filename=\"../book.speechproj\"\r\n\r\n";
    const END: &[u8] = b"\r\n--studio--\r\n";

    pub(in crate::speech::api) type Probe = Arc<Stats>;

    #[derive(Default)]
    pub(in crate::speech::api) struct Stats {
        temp: std::path::PathBuf,
        read_only: bool,
        pub(super) truncate: bool,
        pub(super) ready: tokio::sync::Notify,
        preparing: AtomicUsize,
        published: AtomicUsize,
        outstanding: AtomicUsize,
        peak: AtomicUsize,
        written: AtomicUsize,
    }

    impl Stats {
        pub(super) fn open(&self) -> io::Result<File> {
            if self.read_only {
                return File::open(self.temp.join("keep"));
            }
            tempfile::tempfile_in(&self.temp)
        }

        pub(super) fn received(&self, len: usize) {
            let held = self.outstanding.fetch_add(len, Relaxed) + len;
            self.peak.fetch_max(held, Relaxed);
        }

        pub(super) fn written(&self, len: usize) {
            self.outstanding.fetch_sub(len, Relaxed);
            self.written.fetch_add(len, Relaxed);
        }

        pub(in crate::speech::api) fn preparing(&self, mut file: &File) {
            self.preparing.fetch_add(1, Relaxed);
            assert_eq!(file.stream_position().unwrap(), 0);
            assert_eq!(file.metadata().unwrap().len(), self.written.load(Relaxed) as u64);
        }

        pub(in crate::speech::api) fn published(&self) {
            self.published.fetch_add(1, Relaxed);
        }
    }

    struct Upload {
        _root: tempfile::TempDir,
        app: Router,
        state: AppState,
        probe: Probe,
    }

    impl Upload {
        fn new(mut stats: Stats) -> Self {
            let root = tempfile::tempdir().unwrap();
            let state = AppState::new(root.path());
            stats.temp = root.path().join("uploads");
            for dir in [&stats.temp, &state.workspace, &state.voices_dir] {
                fs::create_dir_all(dir).unwrap();
            }
            fs::write(stats.temp.join("keep"), b"untouched").unwrap();
            let probe = Arc::new(stats);
            let app = Router::new()
                .route("/speechproj/import", post(api::import_package))
                .layer(axum::extract::DefaultBodyLimit::disable())
                .layer(Extension(probe.clone()))
                .with_state(state.clone());
            Self { _root: root, app, state, probe }
        }

        fn check(&self, preparations: usize, publications: usize) {
            assert_eq!(self.probe.preparing.load(Relaxed), preparations);
            assert_eq!(self.probe.published.load(Relaxed), publications);
            assert_eq!(fs::read_dir(&self.state.workspace).unwrap().count(), publications);
            assert_eq!(fs::read_dir(&self.state.voices_dir).unwrap().count(), 0);
            assert_eq!(fs::read_dir(&self.probe.temp).unwrap().count(), 1);
            assert_eq!(fs::read(self.probe.temp.join("keep")).unwrap(), b"untouched");
            assert!(!self.state.repo_root.join("book.speechproj").exists());
        }

        async fn send(&self, body: Body) -> (StatusCode, Value) {
            let response = self.app.clone().oneshot(request(body)).await.unwrap();
            let status = response.status();
            let bytes = to_bytes(response.into_body(), 8192).await.unwrap();
            (status, serde_json::from_slice(&bytes).unwrap())
        }
    }

    fn request(body: Body) -> Request {
        axum::http::Request::builder().method("POST").uri("/speechproj/import")
            .header(header::CONTENT_TYPE, "multipart/form-data; boundary=studio")
            .body(body).unwrap()
    }

    fn archive() -> Vec<u8> {
        let root = tempfile::tempdir().unwrap();
        let paths = api::paths(&AppState::new(root.path()));
        let book = project::from_text("Book", "A chapter.", "Reader");
        crate::speech::save(&paths.workspace, "source", &book).unwrap();
        let (name, _) = package::pack(&paths, "source", false).unwrap();
        fs::read(paths.workspace.join("source/exports").join(name)).unwrap()
    }

    fn fragmented(bytes: Vec<u8>) -> Body {
        Body::from_stream(futures_util::stream::iter(bytes.into_iter().map(|byte| {
            Ok::<_, io::Error>(Bytes::copy_from_slice(&[byte]))
        })))
    }

    #[tokio::test]
    async fn fragmented_boundaries_import_one_project_at_http_eof() {
        let bytes = archive();
        for end in [END, b"\r\n--studio--"] {
            let upload = Upload::new(Stats::default());
            let (status, reply) = upload.send(fragmented([START, &bytes, end].concat())).await;
            assert_eq!(status, StatusCode::OK, "{reply}");
            let pid = reply["project_id"].as_str().unwrap();
            assert_eq!(reply, json!({"project_id": pid, "voices_added": []}));
            assert_eq!(crate::speech::load(&upload.state.workspace, pid).unwrap().name, "Book");
            assert_eq!(upload.probe.written.load(Relaxed), bytes.len());
            upload.check(1, 1);
        }
    }

    #[tokio::test]
    async fn missing_empty_extra_or_incomplete_fields_never_reach_preparation() {
        let bytes = archive();
        let other = b"--studio\r\nContent-Disposition: form-data; name=\"other\"\r\n\r\n";
        for body in [
            b"--studio--\r\n".to_vec(),
            [START, END].concat(),
            [START, &bytes, b"\r\n", START, &bytes, END].concat(),
            [START, &bytes, b"\r\n", other, b"x", END].concat(),
            [other.as_slice(), &bytes, END].concat(),
            [START, &bytes].concat(),
            [START, &bytes, b"\r\n--studio-"].concat(),
            [START, &bytes, b"\r\n--studio--\r"].concat(),
        ] {
            let upload = Upload::new(Stats::default());
            let (status, reply) = upload.send(fragmented(body)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
            assert_eq!(reply["error"], "bad_request");
            upload.check(0, 0);
        }
    }

    #[tokio::test]
    async fn disconnected_while_spooling_releases_the_file_before_reply() {
        let upload = Upload::new(Stats::default());
        let probe = upload.probe.clone();
        let body = Body::from_stream(async_stream::stream! {
            yield Ok(Bytes::from_static(START));
            yield Ok(Bytes::from(vec![1; CHUNK * 4]));
            while probe.written.load(Relaxed) == 0 {
                tokio::task::yield_now().await;
            }
            yield Err(io::Error::other("disconnected"));
        });
        let (status, reply) = tokio::time::timeout(std::time::Duration::from_secs(10), upload.send(body))
            .await.expect("multipart writer did not release its upload");
        assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
        assert_eq!(reply["error"], "bad_request");
        upload.check(0, 0);
    }

    #[tokio::test]
    async fn complete_multipart_with_a_truncated_archive_is_a_package_refusal() {
        let upload = Upload::new(Stats::default());
        let bytes = archive();
        let body = fragmented([START, &bytes[..bytes.len() - 1], END].concat());
        let (status, reply) = upload.send(body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
        assert_eq!(reply["error"], "speechproj-refused");
        upload.check(1, 0);
    }

    #[tokio::test]
    async fn transport_failure_even_after_the_delimiter_prevents_handoff() {
        let bytes = archive();
        for end in [END, b"\r\n--studio"] {
            let upload = Upload::new(Stats::default());
            let probe = upload.probe.clone();
            let data = [START, &bytes, end].concat();
            let body = Body::from_stream(async_stream::stream! {
                yield Ok(data);
                if end == END {
                    probe.ready.notified().await;
                }
                yield Err(io::Error::other("disconnected"));
            });
            let (status, reply) = upload.send(body).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
            assert_eq!(reply["error"], "bad_request");
            if end == END {
                assert_eq!(upload.probe.written.load(Relaxed), bytes.len());
            }
            upload.check(0, 0);
        }
    }

    #[tokio::test]
    async fn write_failure_and_short_file_do_not_expose_the_upload_path() {
        let bytes = archive();
        for read_only in [true, false] {
            let upload = Upload::new(Stats { read_only, truncate: !read_only, ..Default::default() });
            let (status, reply) = upload.send(Body::from([START, &bytes, END].concat())).await;
            assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{reply}");
            assert_eq!(reply["error"], "io_error");
            assert!(!reply["detail"].as_str().unwrap().contains(upload.probe.temp.to_str().unwrap()));
            upload.check(0, 0);
        }
    }

    #[tokio::test]
    async fn cancellation_after_rewind_drops_the_file_before_handoff() {
        let upload = Upload::new(Stats::default());
        let bytes = archive();
        let frames = futures_util::stream::iter([Ok::<_, io::Error>([START, &bytes, END].concat())]);
        let body = Body::from_stream(frames.chain(futures_util::stream::pending()));
        let mut call = tokio::spawn(upload.app.clone().oneshot(request(body)));
        tokio::select! {
            _ = upload.probe.ready.notified() => (),
            result = &mut call => panic!("unexpected completion: {result:?}"),
        }
        call.abort();
        assert!(call.await.unwrap_err().is_cancelled());
        assert_eq!(upload.probe.written.load(Relaxed), bytes.len());
        upload.check(0, 0);
    }

    #[tokio::test]
    async fn ready_frames_stay_bounded_as_the_spooled_file_grows() {
        for count in [8, 256] {
            let upload = Upload::new(Stats::default());
            let data = Bytes::from(vec![3; CHUNK]);
            let frames = std::iter::once(Bytes::from_static(START))
                .chain(std::iter::repeat_n(data, count))
                .chain(std::iter::once(Bytes::from_static(END)));
            let body = Body::from_stream(futures_util::stream::iter(frames.map(Ok::<_, io::Error>)));
            let (status, reply) = upload.send(body).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
            assert_eq!(reply["error"], "speechproj-refused");
            assert_eq!(upload.probe.written.load(Relaxed), count * CHUNK);
            let peak = upload.probe.peak.load(Relaxed);
            assert!((CHUNK..=4 * CHUNK).contains(&peak), "{peak}");
            upload.check(1, 0);
        }
    }
}
