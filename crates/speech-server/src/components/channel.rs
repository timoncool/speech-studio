use super::*;
use futures_util::StreamExt;
use sha2::Digest;
use std::collections::BTreeSet;
use std::future::Future;
use std::io::{ErrorKind, Read};

const HIGHEST: &str = "components.highest.snapshot";
const PENDING: &str = "components.pending";

#[derive(Debug, Clone, Serialize)]
pub(crate) struct Candidate {
    pub revision: u64,
    pub digest: String,
    pub updated_at: String,
    pub overrides_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct ChannelState {
    pub revision: u64,
    pub updated_at: String,
    pub source: &'static str,
    pub can_rollback: bool,
    pub status: String,
    pub overrides_count: usize,
    pub built_in_revision: u64,
    pub checked_at: Option<i64>,
    pub checked_url: Option<&'static str>,
    pub refresh_error: Option<String>,
    pub digest: String,
    pub candidate: Option<Candidate>,
    pub check_status: &'static str,
    pub highest_revision: u64,
}

impl Loaded {
    fn digest(&self) -> String {
        sha2::Sha256::digest(&self.json).iter().map(|byte| format!("{byte:02x}")).collect()
    }

    fn verified(json: Vec<u8>, signature: Vec<u8>, keys: &[&str]) -> Result<Arc<Self>> {
        let catalogue = verify_with_keys(&json, &signature, keys)
            .map_err(|_| anyhow::anyhow!("invalid component catalogue signature or contents"))?;
        let source = if json == BUILT_IN { "built-in" } else { "downloaded" };
        Ok(Arc::new(Self { catalogue, json, signature, source, package_digest: Default::default() }))
    }
}

type Pair = (Vec<u8>, Vec<u8>);

#[derive(Debug, Clone, Copy)]
pub(super) enum Failure {
    Unavailable(&'static str),
    Rejected(&'static str),
}

async fn limited_body<S, B, E>(mut chunks: S) -> Result<Vec<u8>, Failure>
where
    S: futures_util::Stream<Item = Result<B, E>> + Unpin,
    B: AsRef<[u8]>,
{
    let mut bytes = Vec::new();
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk.map_err(|_| Failure::Unavailable("interrupted response"))?;
        let chunk = chunk.as_ref();
        if chunk.len() > LIMIT - bytes.len() {
            return Err(Failure::Rejected("response exceeds the catalogue size limit"));
        }
        bytes.extend_from_slice(chunk);
    }
    Ok(bytes)
}

async fn fetch(client: &reqwest::Client, url: &str) -> Result<Vec<u8>, Failure> {
    let response = client.get(url).header("Cache-Control", "no-cache").send().await
        .map_err(|_| Failure::Unavailable("HTTPS request failed"))?;
    if !response.status().is_success() {
        return Err(Failure::Unavailable("unsuccessful HTTP status"));
    }
    if response.content_length().is_some_and(|size| size > LIMIT as u64) {
        return Err(Failure::Rejected("response exceeds the catalogue size limit"));
    }
    limited_body(response.bytes_stream()).await
}

pub(super) async fn download_pair(url: &'static str) -> Result<Pair, Failure> {
    let client = dub_llm::net::async_builder()
        .timeout(REFRESH_TIMEOUT)
        .https_only(true)
        .build()
        .map_err(|_| Failure::Unavailable("could not initialize the HTTPS client"))?;
    let json = fetch(&client, url).await?;
    let signature = fetch(&client, &format!("{url}.sig")).await?;
    Ok((json, signature))
}

pub(super) static STORE: CatalogueStore = CatalogueStore::new(PUBLIC_KEYS);

pub(super) struct CatalogueStore {
    keys: &'static [&'static str],
    publication: Mutex<Option<Publication>>,
}

impl CatalogueStore {
    pub(super) const fn new(keys: &'static [&'static str]) -> Self {
        Self { keys, publication: Mutex::new(None) }
    }

    pub(super) fn current(&self) -> Arc<Loaded> {
        let guard = self.publication.lock().expect("component catalogue publication");
        guard.as_ref().map(|channel| channel.active.clone()).unwrap_or_else(built_in)
    }

    fn with_root<T>(&self, root: &Path, action: impl FnOnce(&mut Publication) -> T) -> T {
        let mut guard = self.publication.lock().expect("component catalogue publication");
        if guard.as_ref().is_none_or(|channel| channel.root != root) {
            *guard = Some(Publication::open(root, self.keys));
        }
        action(guard.as_mut().unwrap())
    }

    pub(super) fn load_cached(&self, root: &Path) {
        self.with_root(root, |_| ());
    }

    pub(super) fn state(&self, root: &Path) -> ChannelState {
        self.with_root(root, Publication::state)
    }

    pub(super) async fn check<F, Fut>(&self, root: &Path, offline: bool, refresh: bool, download: F) -> Result<ChannelState>
    where
        F: Fn(&'static str) -> Fut,
        Fut: Future<Output = Result<Pair, Failure>>,
    {
        let ticket = Arc::new(());
        let local = self.with_root(root, |channel| {
            channel.ticket = ticket.clone();
            if offline {
                channel.check_status = "offline";
                return Some(channel.state());
            }
            None
        });
        if let Some(state) = local {
            return Ok(state);
        }

        let download = &download;
        let attempts = URLS.iter().map(|&url| async move {
            let result = tokio::time::timeout(REFRESH_TIMEOUT, download(url))
                .await.unwrap_or(Err(Failure::Unavailable("request timed out")));
            (url, result)
        });
        let mut copies = Vec::new();
        let mut failures = Vec::new();
        let mut rejected = false;
        for (url, result) in futures_util::future::join_all(attempts).await {
            let verified = result.and_then(|(json, signature)| {
                Loaded::verified(json, signature, self.keys)
                    .map_err(|_| Failure::Rejected("invalid signature or catalogue contents"))
            });
            match verified {
                Ok(copy) => copies.push((url, copy)),
                Err(Failure::Unavailable(reason)) => failures.push(reason),
                Err(Failure::Rejected(reason)) => {
                    rejected = true;
                    failures.push(reason);
                }
            }
        }

        let mut guard = self.publication.lock().expect("component catalogue publication");
        let channel = guard.as_mut().filter(|channel| Arc::ptr_eq(&ticket, &channel.ticket)).ok_or(CandidateChanged)?;
        channel.checked_at = Some(chrono::Utc::now().timestamp());
        channel.checked_url = None;
        if copies.is_empty() {
            channel.candidate = None;
            channel.check_status = if rejected { "rejected" } else { "unavailable" };
            channel.refresh_error = Some(format!("could not check the component catalogue: {}", failures.join("; ")));
        } else {
            channel.select(copies);
        }
        if refresh {
            if let Some(error) = &channel.refresh_error {
                bail!("{error}");
            }
            if let Some(next) = channel.candidate.clone() {
                channel.publish(next)?;
            }
        }
        Ok(channel.state())
    }

    pub(super) fn accept(&self, root: &Path, revision: u64, digest: &str) -> Result<ChannelState> {
        let mut guard = self.publication.lock().expect("component catalogue publication");
        let channel = guard.as_mut().filter(|channel| channel.root == root).ok_or(CandidateChanged)?;
        if channel.active.catalogue.revision == revision && channel.active.digest() == digest {
            return Ok(channel.state());
        }
        let next = channel.candidate.as_ref()
            .filter(|pair| pair.catalogue.revision == revision && pair.digest() == digest)
            .ok_or(CandidateChanged)?.clone();
        channel.publish(next)?;
        Ok(channel.state())
    }

    pub(super) fn rollback(&self, root: &Path) -> Result<ChannelState> {
        self.with_root(root, |channel| {
            channel.check_highest()?;
            let previous = channel.previous()?.context("there is no previous verified component catalogue")?;
            channel.replace(previous)?;
            Ok(channel.state())
        })
    }
}

struct Publication {
    root: PathBuf,
    keys: &'static [&'static str],
    active: Arc<Loaded>,
    highest: Arc<Loaded>,
    known: BTreeMap<u64, String>,
    disputed: BTreeSet<u64>,
    candidate: Option<Arc<Loaded>>,
    ticket: Arc<()>,
    checked_at: Option<i64>,
    checked_url: Option<&'static str>,
    check_status: &'static str,
    refresh_error: Option<String>,
}

impl Publication {
    fn open(root: &Path, keys: &'static [&'static str]) -> Self {
        let mut channel = Self {
            root: root.to_owned(),
            keys,
            active: built_in(),
            highest: built_in(),
            known: BTreeMap::from([(built_in().catalogue.revision, built_in().digest())]),
            disputed: BTreeSet::new(),
            candidate: None,
            ticket: Arc::new(()),
            checked_at: None,
            checked_url: None,
            check_status: "idle",
            refresh_error: None,
        };
        if let Err(error) = channel.load().map_err(cache_error) {
            tracing::warn!("[components] {error:#}");
            channel.refresh_error = Some(format!("{error:#}"));
            channel.check_status = "rejected";
        }
        channel
    }

    fn remember(&mut self, pair: &Loaded) -> Result<()> {
        let digest = pair.digest();
        let known = self.known.entry(pair.catalogue.revision).or_insert_with(|| digest.clone());
        ensure!(*known == digest, "different signed catalogues for revision {}", pair.catalogue.revision);
        Ok(())
    }

    fn confirmed(&mut self, pair: Arc<Loaded>) -> Result<()> {
        self.remember(&pair)?;
        if pair.catalogue.revision > self.highest.catalogue.revision {
            self.highest = pair;
        }
        Ok(())
    }

    fn check_highest(&mut self) -> Result<()> {
        let dir = cache_dir(&self.root);
        recover(&dir, self.keys).map_err(cache_error).context("could not recover the interrupted catalogue publication")?;
        if let Some(pair) = read_snapshot(&dir.join(HIGHEST), self.keys)
            .context("could not verify the highest confirmed component catalogue")?
        {
            self.confirmed(pair)?;
        }
        Ok(())
    }

    fn previous(&mut self) -> Result<Option<Arc<Loaded>>> {
        let previous = read_snapshot(&cache_dir(&self.root).join(PREVIOUS_SNAPSHOT), self.keys)
            .context("the previous component catalogue cannot be verified")?;
        if let Some(pair) = &previous {
            self.confirmed(pair.clone())?;
        }
        Ok(previous)
    }

    fn load(&mut self) -> Result<()> {
        let dir = cache_dir(&self.root);
        let recovery = recover(&dir, self.keys).context("could not recover the interrupted catalogue publication");
        if let Err(error) = recovery {
            if let Ok(Some(pair)) = read_snapshot(&dir.join(SNAPSHOT), self.keys) {
                self.confirmed(pair.clone())?;
                if pair.catalogue.revision >= built_in().catalogue.revision {
                    self.active = pair;
                }
            }
            return Err(error);
        }
        let highest = read_snapshot(&dir.join(HIGHEST), self.keys);
        if let Ok(Some(pair)) = &highest {
            self.confirmed(pair.clone())?;
        }
        let current = read_snapshot(&dir.join(SNAPSHOT), self.keys);
        let missing = matches!(current, Ok(None));
        let problem = match current {
            Ok(Some(pair)) if pair.catalogue.revision >= built_in().catalogue.revision => {
                self.confirmed(pair.clone())?;
                self.active = pair;
                None
            }
            Ok(Some(_)) => Some("outdated active snapshot"),
            Ok(None) => Some("missing active snapshot"),
            Err(_) => Some("invalid or unreadable active snapshot"),
        };
        if let Some(reason) = problem {
            let mut detail = reason.to_owned();
            match self.previous() {
                Ok(Some(pair)) if pair.catalogue.revision >= built_in().catalogue.revision => self.active = pair,
                Ok(None) if missing && matches!(highest, Ok(None)) => return Ok(()),
                Ok(_) => detail.push_str("; no suitable previous snapshot"),
                Err(error) => detail.push_str(&format!("; {error:#}")),
            }
            let active = &self.active;
            stage_snapshot(&dir, &active.json, &active.signature)?
                .persist(dir.join(SNAPSHOT)).map_err(|err| err.error)
                .context("could not repair the active component catalogue")?;
            self.check_status = "repaired";
            self.refresh_error = Some(format!("{detail}; restored revision {}", active.catalogue.revision));
            tracing::warn!("[components] {detail}; restored revision {}", active.catalogue.revision);
        }
        highest.context("could not verify the highest confirmed component catalogue")?;
        Ok(())
    }

    fn select(&mut self, copies: Vec<(&'static str, Arc<Loaded>)>) {
        self.candidate = None;
        self.refresh_error = None;
        if let Err(error) = self.check_highest() {
            self.check_status = "rejected";
            self.refresh_error = Some(format!("{error:#}"));
            return;
        }
        // Legacy caches can have the highest accepted revision in the rollback slot.
        if let Err(error) = self.previous() {
            tracing::warn!("[components] {error:#}");
        }
        // A mirror going offline cannot resolve a signed conflict. Keep the original
        // digest for local rollback, but neither copy may win a later network check.
        for (_, copy) in &copies {
            let revision = copy.catalogue.revision;
            if let Err(error) = self.remember(copy) {
                self.disputed.insert(revision);
                self.refresh_error = Some(error.to_string());
            } else if self.disputed.contains(&revision) {
                self.refresh_error = Some(format!("different signed catalogues for revision {revision}"));
            }
        }
        if self.refresh_error.is_some() {
            self.check_status = "conflict";
            return;
        }
        let (url, best) = copies.into_iter().max_by_key(|(_, pair)| pair.catalogue.revision).unwrap();
        self.checked_url = Some(url);
        let revision = best.catalogue.revision;
        if revision == self.active.catalogue.revision {
            self.check_status = "current";
        } else if revision > self.highest.catalogue.revision {
            self.check_status = "available";
            self.candidate = Some(best);
        } else {
            self.check_status = "stale";
            self.refresh_error = Some(format!(
                "component catalogue revision {revision} is not newer than confirmed revision {}",
                self.highest.catalogue.revision
            ));
        }
    }

    fn publish(&mut self, next: Arc<Loaded>) -> Result<()> {
        self.check_highest()?;
        if next.catalogue.revision <= self.highest.catalogue.revision {
            return Err(CandidateChanged.into());
        }
        self.replace(next)
    }

    fn replace(&mut self, next: Arc<Loaded>) -> Result<()> {
        let highest = if next.catalogue.revision > self.highest.catalogue.revision { &next } else { &self.highest };
        if let Err(error) = persist(&cache_dir(&self.root), &self.active, &next, highest, self.keys).map_err(cache_error) {
            let detail = format!("could not save the component catalogue: {error:#}");
            self.refresh_error = Some(detail.clone());
            bail!(detail);
        }
        self.highest = highest.clone();
        self.active = next;
        // Both the candidate and any in-flight reply belong to the replaced base, even after a swap back.
        self.ticket = Arc::new(());
        self.candidate = None;
        self.check_status = "current";
        self.refresh_error = None;
        Ok(())
    }

    fn state(&mut self) -> ChannelState {
        let can_rollback = match self.previous() {
            Ok(pair) => pair.is_some(),
            Err(error) => {
                tracing::warn!("[components] {error:#}");
                false
            }
        };
        let loaded = &self.active;
        ChannelState {
            revision: loaded.catalogue.revision,
            updated_at: loaded.catalogue.updated_at.clone(),
            source: loaded.source,
            can_rollback,
            status: if self.refresh_error.is_some() {
                "error".into()
            } else if loaded.source == "downloaded" {
                "updated".into()
            } else {
                "built-in".into()
            },
            overrides_count: override_entries(&loaded.catalogue),
            built_in_revision: built_in().catalogue.revision,
            checked_at: self.checked_at,
            checked_url: self.checked_url,
            refresh_error: self.refresh_error.clone(),
            digest: loaded.digest(),
            candidate: self.candidate.as_ref().map(|pair| Candidate {
                revision: pair.catalogue.revision,
                digest: pair.digest(),
                updated_at: pair.catalogue.updated_at.clone(),
                overrides_count: override_entries(&pair.catalogue),
            }),
            check_status: self.check_status,
            highest_revision: self.highest.catalogue.revision,
        }
    }
}

fn cache_error(error: anyhow::Error) -> anyhow::Error {
    match error.downcast_ref::<std::io::Error>() {
        Some(io) => anyhow::anyhow!("component cache I/O error: {}", io.kind()),
        None => error,
    }
}

fn read_bytes(path: &Path) -> Result<Option<Vec<u8>>> {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut bytes = Vec::new();
    let maximum = 2 * LIMIT + 1;
    file.take(maximum as u64 + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= maximum, "cached catalogue exceeds the size limit");
    Ok(Some(bytes))
}

pub(super) fn read_snapshot(path: &Path, keys: &[&str]) -> Result<Option<Arc<Loaded>>> {
    let Some(bytes) = read_bytes(path).map_err(cache_error)? else { return Ok(None) };
    let (json, signature) = snapshot_parts(&bytes)?;
    ensure!(json.len() <= LIMIT && signature.len() <= LIMIT, "invalid cached catalogue size");
    Loaded::verified(json.to_vec(), signature.to_vec(), keys).map(Some)
}

// Moving the new active snapshot out of the journal commits all three files. Until that
// rename, the originals in the journal can be restored repeatedly, even after a restart.
fn recover(dir: &Path, keys: &[&str]) -> Result<()> {
    let pending = dir.join(PENDING);
    if !pending.try_exists()? {
        return Ok(());
    }
    let next = pending.join(SNAPSHOT);
    if read_snapshot(&next, keys)?.is_some() {
        for name in [PREVIOUS_SNAPSHOT, HIGHEST] {
            let path = dir.join(name);
            if let Some(bytes) = read_bytes(&pending.join(name))? {
                if read_bytes(&path)?.as_ref() == Some(&bytes) {
                    continue;
                }
                let mut original = tempfile::NamedTempFile::new_in(dir)?;
                original.write_all(&bytes)?;
                original.as_file().sync_all()?;
                original.persist(path).map_err(|err| err.error)?;
            } else if path.try_exists()? {
                std::fs::remove_file(path)?;
            }
        }
        std::fs::remove_file(next)?;
    }
    for name in [PREVIOUS_SNAPSHOT, HIGHEST] {
        let backup = pending.join(name);
        if backup.try_exists()? {
            std::fs::remove_file(backup)?;
        }
    }
    std::fs::remove_dir(pending)?;
    Ok(())
}

fn persist(dir: &Path, active: &Loaded, next: &Loaded, highest: &Loaded, keys: &[&str]) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    let previous = stage_snapshot(dir, &active.json, &active.signature)?;
    let high = stage_snapshot(dir, &highest.json, &highest.signature)?;
    let journal = tempfile::tempdir_in(dir)?;
    for name in [PREVIOUS_SNAPSHOT, HIGHEST] {
        if let Some(bytes) = read_bytes(&dir.join(name))? {
            let mut backup = std::fs::File::create(journal.path().join(name))?;
            backup.write_all(&bytes)?;
            backup.sync_all()?;
        }
    }
    stage_snapshot(dir, &next.json, &next.signature)?
        .persist(journal.path().join(SNAPSHOT)).map_err(|err| err.error)?;
    let pending = dir.join(PENDING);
    std::fs::rename(journal.path(), &pending)?;
    let commit = || -> std::io::Result<()> {
        previous.persist(dir.join(PREVIOUS_SNAPSHOT)).map_err(|err| err.error)?;
        high.persist(dir.join(HIGHEST)).map_err(|err| err.error)?;
        std::fs::rename(pending.join(SNAPSHOT), dir.join(SNAPSHOT))
    };
    if let Err(error) = commit() {
        recover(dir, keys).context("could not restore the catalogue backups")?;
        return Err(error.into());
    }
    if let Err(error) = recover(dir, keys).map_err(cache_error) {
        tracing::warn!("[components] could not remove the committed catalogue journal: {error:#}");
    }
    Ok(())
}

#[cfg(test)]
mod tests;
