use std::collections::HashMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use chrono::{DateTime, Datelike, Timelike, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::platform::fs::write_atomic;
use super::played;

const POLICY_FILE: &str = ".live-archive-policy.json";
const MAX_DOCUMENT: u64 = 4096;
const LEASE_HEARTBEAT_SECS: u64 = 30;

static POLICY_LOCKS: LazyLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = LazyLock::new(Default::default);
static RUNTIME: LazyLock<Mutex<HashMap<StateKey, RuntimeEntry>>> = LazyLock::new(Default::default);
static NEXT_RESERVATION: AtomicU64 = AtomicU64::new(1);

#[cfg(test)]
static TEST_NOW: AtomicU64 = AtomicU64::new(0);
#[cfg(test)]
static CLOCK_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Retention {
    Keep,
    None,
    Day,
    Week,
    Month,
}

impl Retention {
    pub(super) fn expires_at(self, ended_at: u64) -> Option<u64> {
        match self {
            Self::Keep => None,
            Self::None => Some(ended_at),
            Self::Day => ended_at.checked_add(24 * 60 * 60),
            Self::Week => ended_at.checked_add(7 * 24 * 60 * 60),
            Self::Month => add_one_month_utc(ended_at),
        }
    }
}

fn is_leap_year(year: i32) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

fn add_one_month_utc(seconds: u64) -> Option<u64> {
    let timestamp = i64::try_from(seconds).ok()?;
    let at = DateTime::<Utc>::from_timestamp(timestamp, 0)?;
    let (year, month) = if at.month() == 12 {
        (at.year().checked_add(1)?, 1)
    } else {
        (at.year(), at.month() + 1)
    };
    let day = at.day().min(days_in_month(year, month));
    let date = chrono::NaiveDate::from_ymd_opt(year, month, day)?;
    let next = date.and_hms_opt(at.hour(), at.minute(), at.second())?.and_utc().timestamp();
    u64::try_from(next).ok()
}

pub(super) fn now() -> u64 {
    #[cfg(test)]
    {
        let frozen = TEST_NOW.load(Ordering::Relaxed);
        if frozen != 0 {
            return frozen;
        }
    }
    crate::platform::time::unix_seconds()
}

#[cfg(test)]
pub(in crate::speech) struct TestClock {
    _lock: std::sync::MutexGuard<'static, ()>,
}

#[cfg(test)]
impl TestClock {
    pub(in crate::speech) fn set(&self, at: u64) {
        TEST_NOW.store(at, Ordering::Relaxed);
    }
}

#[cfg(test)]
impl Drop for TestClock {
    fn drop(&mut self) {
        TEST_NOW.store(0, Ordering::Relaxed);
    }
}

#[cfg(test)]
pub(in crate::speech) fn test_clock(at: u64) -> TestClock {
    let lock = CLOCK_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    TEST_NOW.store(at, Ordering::Relaxed);
    TestClock { _lock: lock }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct Policy {
    pub(super) revision: String,
    pub(super) retention: Retention,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct PolicyDocument {
    version: u8,
    revision: String,
    retention: Retention,
}

#[derive(Debug)]
pub(super) enum PolicyError {
    Changed,
    Invalid(String),
    Write(String),
}

fn workspace_key(workspace: &Path) -> PathBuf {
    let absolute = std::path::absolute(workspace).unwrap_or_else(|_| workspace.to_path_buf());
    #[cfg(windows)]
    {
        PathBuf::from(absolute.to_string_lossy().to_lowercase())
    }
    #[cfg(not(windows))]
    {
        absolute
    }
}

fn policy_path(workspace: &Path) -> PathBuf {
    workspace.join(POLICY_FILE)
}

fn policy_lock(workspace: &Path) -> Arc<Mutex<()>> {
    let key = workspace_key(workspace);
    POLICY_LOCKS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .entry(key)
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

fn revision_number(text: &str) -> Result<u64, String> {
    if text.is_empty() || text.len() > 20 || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(format!("invalid Live archive policy revision {text:?}"));
    }
    let value = text
        .parse::<u64>()
        .map_err(|error| format!("invalid Live archive policy revision {text:?}: {error}"))?;
    if value.to_string() != text {
        return Err(format!("invalid Live archive policy revision {text:?}"));
    }
    Ok(value)
}

fn read_document(workspace: &Path) -> Result<Option<Vec<u8>>, String> {
    let path = policy_path(workspace);
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    if !metadata.file_type().is_file() || metadata.len() > MAX_DOCUMENT {
        return Err(format!("{}: invalid Live archive policy document", path.display()));
    }
    let bytes = fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    if bytes.len() as u64 > MAX_DOCUMENT {
        return Err(format!("{}: invalid Live archive policy document", path.display()));
    }
    Ok(Some(bytes))
}

fn parse_document(bytes: &[u8]) -> Result<Policy, String> {
    let document: PolicyDocument =
        serde_json::from_slice(bytes).map_err(|error| format!("invalid Live archive policy: {error}"))?;
    if document.version != 1 {
        return Err(format!(
            "invalid Live archive policy version {}",
            document.version
        ));
    }
    revision_number(&document.revision)?;
    Ok(Policy {
        revision: document.revision,
        retention: document.retention,
    })
}

fn read_locked(workspace: &Path) -> Result<Policy, String> {
    match read_document(workspace)? {
        Some(bytes) => parse_document(&bytes),
        None => Ok(Policy {
            revision: "0".into(),
            retention: Retention::Keep,
        }),
    }
}

pub(super) fn read(workspace: &Path) -> Result<Policy, String> {
    let lock = policy_lock(workspace);
    let _turn = lock.lock().unwrap_or_else(|p| p.into_inner());
    read_locked(workspace)
}

pub(super) fn update(workspace: &Path, revision: &str, retention: Retention) -> Result<Policy, PolicyError> {
    let lock = policy_lock(workspace);
    let _turn = lock.lock().unwrap_or_else(|p| p.into_inner());
    let current = read_locked(workspace).map_err(PolicyError::Invalid)?;
    if current.revision != revision {
        return Err(PolicyError::Changed);
    }
    let next = revision_number(&current.revision)
        .and_then(|value| value.checked_add(1).ok_or_else(|| "Live archive policy revision overflow".to_string()))
        .map_err(PolicyError::Invalid)?;
    let document = PolicyDocument {
        version: 1,
        revision: next.to_string(),
        retention,
    };
    let bytes = serde_json::to_vec(&document).map_err(|error| PolicyError::Write(error.to_string()))?;
    write_atomic(&policy_path(workspace), &bytes).map_err(PolicyError::Write)?;
    Ok(Policy {
        revision: next.to_string(),
        retention,
    })
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum LeaseKind {
    Reader,
    Player,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::speech) enum Target {
    Close,
    Delete,
    Promote,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ReserveError {
    Busy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LeaseError {
    NotFound,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct StateKey {
    workspace: PathBuf,
    pid: String,
}

#[derive(Clone)]
struct Lease {
    kind: LeaseKind,
    window: String,
    generation: String,
    heartbeat: u64,
}

struct ReservationState {
    id: u64,
    target: Target,
    generation: String,
}

#[derive(Default)]
struct RuntimeEntry {
    leases: HashMap<String, Lease>,
    reservation: Option<ReservationState>,
    playback: Option<Arc<played::Session>>,
    closed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct GuardState {
    pub(super) leases: usize,
    pub(super) players: usize,
    pub(super) stale_leases: usize,
    pub(super) reservation: bool,
    pub(super) known: bool,
}

impl GuardState {
    pub(super) fn busy(self) -> bool {
        self.leases > 0 || self.reservation
    }

    pub(super) fn playback_uncertain(self) -> bool {
        self.players > 0 || self.stale_leases > 0
    }
}

fn state_key(workspace: &Path, pid: &str) -> StateKey {
    StateKey {
        workspace: workspace_key(workspace),
        pid: pid.to_string(),
    }
}

pub(super) fn init_session(workspace: &Path, pid: &str, generation: String) -> Arc<played::Session> {
    let session = Arc::new(played::Session::new(generation));
    let mut map = RUNTIME.lock().unwrap_or_else(|p| p.into_inner());
    let entry = map.entry(state_key(workspace, pid)).or_default();
    entry.playback = Some(session.clone());
    entry.closed = false;
    session
}

pub(super) fn playback(workspace: &Path, pid: &str) -> Option<Arc<played::Session>> {
    let map = RUNTIME.lock().unwrap_or_else(|p| p.into_inner());
    map.get(&state_key(workspace, pid))?.playback.clone()
}

pub(in crate::speech) fn live_block(workspace: &Path, pid: &str, block: &str) -> Option<Arc<Mutex<played::Playback>>> {
    let map = RUNTIME.lock().unwrap_or_else(|p| p.into_inner());
    let entry = map.get(&state_key(workspace, pid))?;
    if entry.closed {
        return None;
    }
    entry.playback.as_ref()?.block(block)
}

pub(super) fn played(
    workspace: &Path,
    pid: &str,
    generation: &str,
    window: &str,
    token: &str,
    block: &super::sp::Block,
    receipt: played::Receipt,
) -> Option<serde_json::Value> {
    // Release must not be able to slip between validation and advancing the cursor.
    let map = RUNTIME.lock().unwrap_or_else(|p| p.into_inner());
    let entry = map.get(&state_key(workspace, pid))?;
    let lease = entry.leases.get(token)?;
    let session = entry.playback.as_ref()?;
    if entry.closed || lease.kind != LeaseKind::Player || lease.window != window
        || lease.generation != generation || session.generation != generation
        || now().saturating_sub(lease.heartbeat) > LEASE_HEARTBEAT_SECS
    {
        return None;
    }
    crate::speech::live::with_player(window, |player| session.confirm(block, player, receipt))
}

pub(super) fn forget_session(workspace: &Path, pid: &str) {
    RUNTIME
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .remove(&state_key(workspace, pid));
}

pub(super) fn guard_state(workspace: &Path, pid: &str) -> GuardState {
    let key = state_key(workspace, pid);
    let map = RUNTIME.lock().unwrap_or_else(|p| p.into_inner());
    let Some(entry) = map.get(&key) else {
        return GuardState {
            leases: 0,
            players: 0,
            stale_leases: 0,
            reservation: false,
            known: false,
        };
    };
    let at = now();
    let players = entry
        .leases
        .values()
        .filter(|lease| lease.kind == LeaseKind::Player)
        .count();
    let stale_leases = entry
        .leases
        .values()
        .filter(|lease| at.saturating_sub(lease.heartbeat) > LEASE_HEARTBEAT_SECS)
        .count();
    GuardState {
        leases: entry.leases.len(),
        players,
        stale_leases,
        reservation: entry.reservation.is_some(),
        known: true,
    }
}

pub(super) fn acquire(
    workspace: &Path,
    pid: &str,
    generation: &str,
    window: &str,
    kind: LeaseKind,
) -> Result<String, ReserveError> {
    let key = state_key(workspace, pid);
    let mut map = RUNTIME.lock().unwrap_or_else(|p| p.into_inner());
    let entry = map.entry(key).or_default();
    if entry.reservation.is_some() {
        return Err(ReserveError::Busy);
    }
    let token = Uuid::new_v4().to_string();
    entry.leases.insert(
        token.clone(),
        Lease {
            kind,
            window: window.to_string(),
            generation: generation.to_string(),
            heartbeat: now(),
        },
    );
    Ok(token)
}

pub(super) fn renew(
    workspace: &Path,
    pid: &str,
    generation: &str,
    window: &str,
    token: &str,
) -> Result<(), LeaseError> {
    let key = state_key(workspace, pid);
    let mut map = RUNTIME.lock().unwrap_or_else(|p| p.into_inner());
    let entry = map.get_mut(&key).ok_or(LeaseError::NotFound)?;
    let lease = entry.leases.get_mut(token).ok_or(LeaseError::NotFound)?;
    if lease.window != window || lease.generation != generation {
        return Err(LeaseError::NotFound);
    }
    lease.heartbeat = now();
    Ok(())
}

pub(super) fn release(
    workspace: &Path,
    pid: &str,
    generation: &str,
    window: &str,
    token: &str,
) -> Result<(), LeaseError> {
    let key = state_key(workspace, pid);
    let mut map = RUNTIME.lock().unwrap_or_else(|p| p.into_inner());
    let entry = map.get_mut(&key).ok_or(LeaseError::NotFound)?;
    let Some(lease) = entry.leases.get(token) else {
        return Err(LeaseError::NotFound);
    };
    if lease.window != window || lease.generation != generation {
        return Err(LeaseError::NotFound);
    }
    entry.leases.remove(token);
    Ok(())
}

pub(in crate::speech) struct Reservation {
    key: StateKey,
    id: u64,
    target: Target,
    generation: String,
    active: bool,
}

impl Reservation {
    pub(super) fn generation(&self) -> &str {
        &self.generation
    }

    pub(super) fn target(&self) -> Target {
        self.target
    }

    pub(super) fn is_active(&self) -> bool {
        if !self.active {
            return false;
        }
        let map = RUNTIME.lock().unwrap_or_else(|p| p.into_inner());
        map.get(&self.key).and_then(|entry| entry.reservation.as_ref()).is_some_and(|reservation| {
            reservation.id == self.id
                && reservation.target == self.target
                && reservation.generation == self.generation
        })
    }

    pub(in crate::speech) fn commit(mut self) {
        self.clear(true);
        self.active = false;
    }

    fn clear(&self, committed: bool) {
        let mut map = RUNTIME.lock().unwrap_or_else(|p| p.into_inner());
        let Some(entry) = map.get_mut(&self.key) else { return };
        if entry.reservation.as_ref().is_some_and(|reservation| reservation.id == self.id) {
            entry.reservation = None;
            if committed {
                match self.target {
                    Target::Close => entry.closed = true,
                    Target::Delete | Target::Promote => entry.playback = None,
                }
            }
        }
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if self.active {
            self.clear(false);
        }
    }
}

pub(super) fn reserve(
    workspace: &Path,
    pid: &str,
    generation: &str,
    target: Target,
) -> Result<Reservation, ReserveError> {
    let key = state_key(workspace, pid);
    let mut map = RUNTIME.lock().unwrap_or_else(|p| p.into_inner());
    let entry = map.entry(key.clone()).or_default();
    if !entry.leases.is_empty() || entry.reservation.is_some() {
        return Err(ReserveError::Busy);
    }
    let id = NEXT_RESERVATION.fetch_add(1, Ordering::Relaxed);
    entry.reservation = Some(ReservationState {
        id,
        target,
        generation: generation.to_string(),
    });
    Ok(Reservation {
        key,
        id,
        target,
        generation: generation.to_string(),
        active: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn utc(year: i32, month: u32, day: u32, hour: u32, minute: u32, second: u32) -> u64 {
        chrono::Utc
            .with_ymd_and_hms(year, month, day, hour, minute, second)
            .single()
            .unwrap()
            .timestamp() as u64
    }

    #[test]
    fn retention_deadlines_follow_utc_calendar_boundaries() {
        let jan31 = utc(2025, 1, 31, 12, 30, 0);
        assert_eq!(Retention::Keep.expires_at(jan31), None);
        assert_eq!(Retention::None.expires_at(jan31), Some(jan31));
        assert_eq!(Retention::Day.expires_at(jan31), Some(jan31 + 24 * 60 * 60));
        assert_eq!(Retention::Week.expires_at(jan31), Some(jan31 + 7 * 24 * 60 * 60));
        assert_eq!(Retention::Month.expires_at(jan31), Some(utc(2025, 2, 28, 12, 30, 0)));
        let leap = utc(2024, 1, 31, 12, 30, 0);
        assert_eq!(Retention::Month.expires_at(leap), Some(utc(2024, 2, 29, 12, 30, 0)));
        assert_eq!(Retention::Month.expires_at(utc(2025, 3, 31, 0, 0, 0)), Some(utc(2025, 4, 30, 0, 0, 0)));
        assert_eq!(
            Retention::Month.expires_at(utc(2025, 12, 31, 23, 59, 59)),
            Some(utc(2026, 1, 31, 23, 59, 59))
        );
    }

    #[test]
    fn policy_updates_require_the_current_revision_and_never_default_corruption_to_none() {
        let _slot = crate::listening::recognition::TEST_SLOT.lock().unwrap_or_else(|p| p.into_inner());
        let root = tempfile::tempdir().unwrap();
        assert_eq!(
            read(root.path()).unwrap(),
            Policy {
                revision: "0".into(),
                retention: Retention::Keep
            }
        );
        let saved = update(root.path(), "0", Retention::Day).unwrap();
        assert_eq!(saved.revision, "1");
        assert_eq!(read(root.path()).unwrap(), saved);
        assert!(matches!(update(root.path(), "0", Retention::Week), Err(PolicyError::Changed)));
        for bad in [
            br#"{"version":1,"revision":"1"}"#.as_slice(),
            br#"{"version":1,"revision":"1","retention":"none","extra":true}"#.as_slice(),
            br#"{"version":1,"revision":"1","retention":"hour"}"#.as_slice(),
            br#"{"version":2,"revision":"1","retention":"none"}"#.as_slice(),
        ] {
            fs::write(policy_path(root.path()), bad).unwrap();
            assert!(read(root.path()).is_err());
            assert!(matches!(update(root.path(), "1", Retention::Keep), Err(PolicyError::Invalid(_))));
            assert_eq!(fs::read(policy_path(root.path())).unwrap(), bad);
        }
    }

    #[cfg(windows)]
    #[test]
    fn failed_policy_replacement_keeps_the_previous_document() {
        use std::os::windows::fs::OpenOptionsExt;

        let _slot = crate::listening::recognition::TEST_SLOT.lock().unwrap_or_else(|p| p.into_inner());
        let root = tempfile::tempdir().unwrap();
        update(root.path(), "0", Retention::Week).unwrap();
        let path = policy_path(root.path());
        let before = fs::read(&path).unwrap();
        let lock = fs::OpenOptions::new().read(true).share_mode(1).open(&path).unwrap();
        assert!(matches!(update(root.path(), "1", Retention::Month), Err(PolicyError::Write(_))));
        drop(lock);
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(read(root.path()).unwrap().retention, Retention::Week);
    }

    #[test]
    fn leases_keep_windows_and_generations_independent_and_stale_heartbeats_do_not_release() {
        let _slot = crate::listening::recognition::TEST_SLOT.lock().unwrap_or_else(|p| p.into_inner());
        let clock = test_clock(1_700_000_000);
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path();
        let generation = "generation-a";
        init_session(workspace, "session1", generation.into());
        let one = acquire(workspace, "session1", generation, "window-a", LeaseKind::Reader).unwrap();
        let two = acquire(workspace, "session1", generation, "window-b", LeaseKind::Player).unwrap();
        assert_ne!(one, two);
        assert_eq!(renew(workspace, "session1", "generation-b", "window-a", &one), Err(LeaseError::NotFound));
        assert_eq!(renew(workspace, "session1", generation, "window-b", &one), Err(LeaseError::NotFound));
        assert_eq!(release(workspace, "session1", generation, "window-b", &one), Err(LeaseError::NotFound));
        assert_eq!(guard_state(workspace, "session1").leases, 2);

        clock.set(1_700_000_000 + LEASE_HEARTBEAT_SECS + 1);
        let state = guard_state(workspace, "session1");
        assert_eq!((state.leases, state.players, state.stale_leases), (2, 1, 2));
        assert!(state.busy());
        assert_eq!(release(workspace, "session1", generation, "window-a", &one), Ok(()));
        assert_eq!(guard_state(workspace, "session1").leases, 1);
        assert_eq!(renew(workspace, "session1", generation, "window-b", &two), Ok(()));
        assert_eq!(guard_state(workspace, "session1").stale_leases, 0);
        assert_eq!(release(workspace, "session1", generation, "window-b", &two), Ok(()));
        assert!(!guard_state(workspace, "session1").busy());

        let reserved = reserve(workspace, "session1", generation, Target::Promote).unwrap();
        assert_eq!(acquire(workspace, "session1", generation, "window-a", LeaseKind::Reader), Err(ReserveError::Busy));
        assert!(reserved.is_active());
        reserved.commit();
        assert!(!guard_state(workspace, "session1").reservation);
    }
}
