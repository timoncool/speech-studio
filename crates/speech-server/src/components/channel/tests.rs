use super::*;
use super::super::tests::{historical_channel, TEST_JSON, TEST_KEYS as KEYS, TEST_SIGNATURE};
use std::fs;

fn builtin_pair() -> Pair {
    let base = built_in();
    (base.json.clone(), base.signature.clone())
}

fn update() -> Pair {
    (TEST_JSON.as_bytes().to_vec(), TEST_SIGNATURE.as_bytes().to_vec())
}

async fn newer(_: &'static str) -> Result<Pair, Failure> {
    Ok(update())
}

#[tokio::test]
async fn check_both_copies_without_publishing_and_confirm_the_exact_digest() {
    let _history = historical_channel();
    for selected in URLS {
        let root = tempfile::tempdir().unwrap();
        let store = CatalogueStore::new(KEYS);
        let calls = Mutex::new(Vec::new());
        let state = store.check(root.path(), false, false, |url| {
            calls.lock().unwrap().push(url);
            async move { Ok(if url == *selected { update() } else { builtin_pair() }) }
        }).await.unwrap();
        assert_eq!(calls.into_inner().unwrap(), URLS);
        assert_eq!(state.checked_url, Some(*selected));
        assert!(state.checked_at.is_some());
        assert_eq!(state.check_status, "available");
        assert_eq!(state.highest_revision, 1);
        assert_eq!(state.revision, 1);
        assert_eq!(state.digest, built_in().digest());
        let candidate = state.candidate.unwrap();
        assert_eq!(candidate.revision, 2);
        assert_eq!(candidate.updated_at, "2026-12-10");
        assert_eq!(candidate.overrides_count, 1);
        let expected: String = sha2::Sha256::digest(TEST_JSON.as_bytes())
            .iter().map(|byte| format!("{byte:02x}")).collect();
        assert_eq!(candidate.digest, expected);
        assert_eq!(store.current().json, built_in().json);
        assert!(!cache_dir(root.path()).exists());
        let other = tempfile::tempdir().unwrap();
        for (path, revision, digest) in [
            (other.path(), 2, &candidate.digest),
            (root.path(), 3, &candidate.digest),
            (root.path(), 2, &state.digest),
        ] {
            assert!(store.accept(path, revision, digest).unwrap_err().is::<CandidateChanged>());
        }
        assert!(!cache_dir(root.path()).exists());
        let accepted = store.accept(root.path(), 2, &candidate.digest).unwrap();
        assert_eq!(accepted.highest_revision, 2);
        assert_eq!(accepted.digest, candidate.digest);
        assert!(accepted.candidate.is_none());
        assert!(accepted.can_rollback);
        let again = store.accept(root.path(), 2, &candidate.digest).unwrap();
        assert_eq!(again.digest, candidate.digest);
        assert_eq!(store.rollback(root.path()).unwrap().revision, 1);
        assert!(store.accept(root.path(), 2, &candidate.digest).unwrap_err().is::<CandidateChanged>());
    }
}

#[tokio::test]
async fn different_signed_revision_three_cannot_replace_the_real_builtin() {
    use super::super::upgrade_tests::{R3_JSON, R3_SIGNATURE, UPGRADE_KEYS};
    let root = tempfile::tempdir().unwrap();
    let store = CatalogueStore::new(UPGRADE_KEYS);
    let alternate = |_| async { Ok((R3_JSON.to_vec(), R3_SIGNATURE.to_vec())) };
    let state = store.check(root.path(), false, false, alternate).await.unwrap();
    assert_eq!((state.revision, state.highest_revision), (3, 3));
    assert_eq!(state.check_status, "conflict");
    assert!(state.candidate.is_none());
    let error = store.check(root.path(), false, true, alternate).await.unwrap_err();
    assert_eq!(error.to_string(), "different signed catalogues for revision 3");
    assert_eq!(store.current().json, BUILT_IN);
    assert!(!cache_dir(root.path()).exists());
}

#[tokio::test]
async fn older_signed_revision_cannot_replace_the_real_builtin() {
    let root = tempfile::tempdir().unwrap();
    let store = CatalogueStore::new(KEYS);
    let state = store.check(root.path(), false, false, newer).await.unwrap();
    assert_eq!((state.revision, state.highest_revision), (3, 3));
    assert_eq!(state.check_status, "stale");
    assert!(state.candidate.is_none());
    let error = store.check(root.path(), false, true, newer).await.unwrap_err();
    assert_eq!(error.to_string(), "component catalogue revision 2 is not newer than confirmed revision 3");
    assert_eq!(store.current().json, BUILT_IN);
    assert!(!cache_dir(root.path()).exists());
}

#[tokio::test]
async fn offline_never_constructs_transport_and_current_never_writes() {
    let root = tempfile::tempdir().unwrap();
    let store = CatalogueStore::new(KEYS);
    let calls = std::cell::Cell::new(0);
    let offline = store.check(root.path(), true, false, |url| {
        calls.set(calls.get() + 1);
        newer(url)
    }).await.unwrap();
    assert_eq!(calls.get(), 0);
    assert_eq!(offline.check_status, "offline");
    assert!(offline.checked_at.is_none());
    assert!(offline.checked_url.is_none());
    let current = store.check(root.path(), false, true, |_| async { Ok(builtin_pair()) }).await.unwrap();
    assert_eq!(current.check_status, "current");
    assert!(current.candidate.is_none());
    assert!(!cache_dir(root.path()).exists());
}

#[tokio::test]
async fn one_timeout_or_rejection_does_not_hide_a_good_copy() {
    let _history = historical_channel();
    for failed in URLS {
        for failure in [Failure::Unavailable("request timed out"), Failure::Rejected("oversized body")] {
            let root = tempfile::tempdir().unwrap();
            let store = CatalogueStore::new(KEYS);
            let result = store.check(root.path(), false, true, |url| async move {
                if url == *failed { Err(failure) } else { Ok(update()) }
            }).await.unwrap();
            assert_eq!(result.revision, 2);
            assert_ne!(result.checked_url, Some(*failed));
            assert!(result.refresh_error.is_none());
        }
    }
}

#[tokio::test]
async fn never_combine_copies_or_publish_tampered_bytes() {
    let root = tempfile::tempdir().unwrap();
    let store = CatalogueStore::new(KEYS);
    let result = store.check(root.path(), false, false, |url| async move {
        let (json, sig) = update();
        Ok(if url == URLS[0] { (json, BUILT_IN_SIGNATURE.to_vec()) } else { (BUILT_IN.to_vec(), sig) })
    }).await.unwrap();
    assert_eq!(result.check_status, "rejected");
    assert!(result.candidate.is_none());
    let error = store.check(root.path(), false, true, |_| async {
        let (mut json, sig) = update();
        json[10] ^= 1;
        Ok((json, sig))
    }).await.unwrap_err();
    assert!(error.to_string().contains("signature"));
    assert_eq!(store.current().json, BUILT_IN);
    assert!(!cache_dir(root.path()).exists());
    assert!(verify(TEST_JSON.as_bytes(), TEST_SIGNATURE.as_bytes()).is_err());
}

#[tokio::test]
async fn a_disputed_revision_cannot_win_refresh_when_one_mirror_fails() {
    let _history = historical_channel();
    let root = tempfile::tempdir().unwrap();
    let (json, signature) = update();
    let signed = Loaded::verified(json, signature, KEYS).unwrap();
    let mut catalogue = signed.catalogue.clone();
    catalogue.updated_at.push(' ');
    let alternate = Arc::new(super::super::variants::fixture(catalogue));
    for surviving_url in URLS {
        let store = CatalogueStore::new(KEYS);
        let copies = URLS.iter().map(|&url| {
            (url, if url == *surviving_url { signed.clone() } else { alternate.clone() })
        }).collect();
        store.with_root(root.path(), |channel| channel.select(copies));
        assert_eq!(store.state(root.path()).check_status, "conflict");
        let result = store.check(root.path(), false, true, |url| async move {
            if url == *surviving_url { Ok(update()) } else { Err(Failure::Unavailable("request timed out")) }
        }).await;
        assert!(result.unwrap_err().to_string().contains("different signed catalogues"));
        let state = store.state(root.path());
        assert_eq!(state.check_status, "conflict");
        assert!(state.candidate.is_none());
        assert_eq!(state.digest, built_in().digest());
        assert!(!cache_dir(root.path()).exists());
    }
}

#[test]
fn conflicts_include_non_winners_active_and_previously_seen_candidates() {
    let _history = historical_channel();
    let root = tempfile::tempdir().unwrap();
    let (json, signature) = update();
    let signed = Loaded::verified(json, signature, KEYS).unwrap();
    let alternate = |revision| {
        let mut catalogue = signed.catalogue.clone();
        catalogue.revision = revision;
        catalogue.updated_at.push(' ');
        Arc::new(super::super::variants::fixture(catalogue))
    };
    for reverse in [false, true] {
        let mut channel = Publication::open(root.path(), KEYS);
        let mut copies = vec![(URLS[0], signed.clone()), (URLS[1], alternate(2))];
        if reverse {
            copies.reverse();
        }
        channel.select(copies.clone());
        assert_eq!(channel.check_status, "conflict");
        assert!(channel.candidate.is_none());
        assert!(channel.refresh_error.is_some());
        for survivor in copies {
            channel.select(vec![survivor]);
            assert_eq!(channel.check_status, "conflict");
            assert!(channel.candidate.is_none());
            assert!(channel.refresh_error.is_some());
        }
        channel.select(vec![(URLS[0], alternate(3))]);
        assert_eq!(channel.check_status, "available");
        assert_eq!(channel.candidate.unwrap().catalogue.revision, 3);
    }
    let mut channel = Publication::open(root.path(), KEYS);
    channel.select(vec![(URLS[0], alternate(1)), (URLS[1], signed.clone())]);
    assert_eq!(channel.check_status, "conflict");
    assert!(channel.candidate.is_none());
    channel.select(vec![(URLS[0], signed.clone())]);
    assert_eq!(channel.check_status, "available");
    channel.select(vec![(URLS[0], alternate(2)), (URLS[1], alternate(3))]);
    assert_eq!(channel.check_status, "conflict");
    assert!(channel.candidate.is_none());
    assert_eq!(channel.active.json, built_in().json);
}

#[test]
fn every_pin_requires_size_and_https_without_credentials() {
    let mut pin = super::super::variants::replacement("https://example.org/model");
    pin.size = 0;
    assert!(check_file("model", &pin).is_err());
    pin.size = 1;
    for bad in [
        "http://example.org/file", "https://", "https:///file", "https://?query",
        "https://user:password@example.org/file", "https://@example.org",
        "https://example.org:99999", "https://bad host/file", "https://example.org\\file",
    ] {
        pin.url = bad.into();
        assert!(check_file("model", &pin).is_err(), "{bad}");
        pin.url = "https://example.org/file".into();
        pin.mirrors = vec![bad.into()];
        assert!(check_file("model", &pin).is_err(), "{bad}");
        pin.mirrors.clear();
    }
    assert!(check_file("model", &pin).is_ok());
}

#[tokio::test]
async fn chunk_limit_without_content_length_stops_before_the_next_read() {
    let chunks = [Ok::<_, ()>(vec![0; LIMIT]), Ok(vec![1])]
        .into_iter().chain(std::iter::once_with(|| panic!("continued after overflow")));
    assert!(matches!(limited_body(futures_util::stream::iter(chunks)).await, Err(Failure::Rejected(_))));
    let body = limited_body(futures_util::stream::iter([Ok::<_, ()>(vec![0; LIMIT])])).await.unwrap();
    assert_eq!(body.len(), LIMIT);
}

#[tokio::test]
async fn transport_and_verification_errors_do_not_expose_credentials_or_paths() {
    let root = tempfile::tempdir().unwrap();
    let store = CatalogueStore::new(KEYS);
    let secret = "https://name:password@example.org/private/path?token=secret";
    let error = store.check(root.path(), false, true, |_| async {
        let chunks = futures_util::stream::iter([Err::<Vec<u8>, _>(secret)]);
        Ok((limited_body(chunks).await?, Vec::new()))
    }).await.unwrap_err();
    assert_eq!(store.state(root.path()).check_status, "unavailable");
    let refused = store.check(root.path(), false, true, |_| async {
        Ok((secret.as_bytes().to_vec(), secret.as_bytes().to_vec()))
    }).await.unwrap_err();
    for message in [format!("{error:#}"), format!("{refused:#}"), store.state(root.path()).refresh_error.unwrap()] {
        for private in ["password", "secret", "https://", "/private", &root.path().display().to_string()] {
            assert!(!message.contains(private), "{message}");
        }
    }
}

#[tokio::test]
async fn late_refresh_cannot_undo_accept_then_rollback_or_a_later_check() {
    let _history = historical_channel();
    let root = tempfile::tempdir().unwrap();
    let store = CatalogueStore::new(KEYS);
    let candidate = store.check(root.path(), false, false, newer).await.unwrap().candidate.unwrap();
    let release = tokio::sync::Notify::new();
    let slow = |_| async {
        release.notified().await;
        Ok(update())
    };
    let refresh = store.check(root.path(), false, true, slow);
    tokio::pin!(refresh);
    assert!(futures_util::poll!(&mut refresh).is_pending());
    store.accept(root.path(), 2, &candidate.digest).unwrap();
    store.rollback(root.path()).unwrap();
    release.notify_waiters();
    assert!(refresh.await.unwrap_err().is::<CandidateChanged>());
    assert_eq!(store.current().json, built_in().json);

    let older = store.check(root.path(), false, false, slow);
    tokio::pin!(older);
    assert!(futures_util::poll!(&mut older).is_pending());
    let later = store.check(root.path(), false, false, |_| async { Ok(builtin_pair()) }).await.unwrap();
    release.notify_waiters();
    assert!(older.await.unwrap_err().is::<CandidateChanged>());
    assert_eq!(later.check_status, "current");
    assert_eq!(store.state(root.path()).check_status, "current");
}

#[tokio::test]
async fn rollback_survives_restart_and_does_not_lower_the_network_floor() {
    let _history = historical_channel();
    let root = tempfile::tempdir().unwrap();
    let store = CatalogueStore::new(KEYS);
    let active = store.check(root.path(), false, true, newer).await.unwrap();
    let restored = store.rollback(root.path()).unwrap();
    assert_eq!(restored.revision, 1);
    assert_eq!(restored.highest_revision, 2);
    let dir = cache_dir(root.path());
    let previous = fs::read(dir.join(PREVIOUS_SNAPSHOT)).unwrap();
    fs::remove_file(dir.join(PREVIOUS_SNAPSHOT)).unwrap();
    let reopened = CatalogueStore::new(KEYS);
    reopened.load_cached(root.path());
    assert!(reopened.check(root.path(), false, true, newer).await.is_err());
    let state = reopened.state(root.path());
    assert_eq!(state.revision, 1);
    assert_eq!(state.check_status, "stale");
    assert!(state.candidate.is_none());
    assert_eq!(state.highest_revision, 2);
    fs::write(dir.join(PREVIOUS_SNAPSHOT), previous).unwrap();
    assert_eq!(reopened.rollback(root.path()).unwrap().digest, active.digest);
    assert_eq!(reopened.rollback(root.path()).unwrap().revision, 1);

    fs::remove_file(dir.join(HIGHEST)).unwrap();
    let legacy = CatalogueStore::new(KEYS);
    let result = legacy.check(root.path(), false, false, newer).await.unwrap();
    assert_eq!(result.check_status, "stale");
    assert_eq!(result.highest_revision, 2);
    assert_eq!(legacy.rollback(root.path()).unwrap().revision, 2);
}

#[tokio::test]
async fn repair_primary_from_previous_then_builtin_and_reopen_the_repaired_file() {
    let _history = historical_channel();
    let root = tempfile::tempdir().unwrap();
    let store = CatalogueStore::new(KEYS);
    store.check(root.path(), false, true, newer).await.unwrap();
    store.rollback(root.path()).unwrap();
    let dir = cache_dir(root.path());
    for revision in [2, 1] {
        fs::write(dir.join(SNAPSHOT), b"not a snapshot").unwrap();
        if revision == 1 {
            fs::write(dir.join(PREVIOUS_SNAPSHOT), b"bad\n{}").unwrap();
        }
        let reopened = CatalogueStore::new(KEYS);
        let result = reopened.state(root.path());
        assert_eq!(result.check_status, "repaired");
        assert!(result.refresh_error.is_some());
        assert_eq!(result.revision, revision);
        let again = CatalogueStore::new(KEYS);
        again.load_cached(root.path());
        assert_eq!(again.current().catalogue.revision, revision);
        assert_eq!(again.state(root.path()).check_status, "idle");
    }
}

#[tokio::test]
async fn valid_primary_does_not_depend_on_readable_previous() {
    let _history = historical_channel();
    let root = tempfile::tempdir().unwrap();
    let store = CatalogueStore::new(KEYS);
    store.check(root.path(), false, true, newer).await.unwrap();
    let dir = cache_dir(root.path());
    fs::remove_file(dir.join(PREVIOUS_SNAPSHOT)).unwrap();
    fs::create_dir(dir.join(PREVIOUS_SNAPSHOT)).unwrap();
    let reopened = CatalogueStore::new(KEYS);
    reopened.load_cached(root.path());
    assert_eq!(reopened.current().catalogue.revision, 2);
    assert_eq!(reopened.state(root.path()).status, "updated");
    assert!(!reopened.state(root.path()).can_rollback);
    assert!(reopened.rollback(root.path()).is_err());
}

#[tokio::test]
async fn failed_final_rename_preserves_previous_and_high_water_for_retry() {
    let _history = historical_channel();
    let root = tempfile::tempdir().unwrap();
    let store = CatalogueStore::new(KEYS);
    store.check(root.path(), false, true, newer).await.unwrap();
    let dir = cache_dir(root.path());
    let active = dir.join(SNAPSHOT);
    let previous = fs::read(dir.join(PREVIOUS_SNAPSHOT)).unwrap();
    let highest = fs::read(dir.join(HIGHEST)).unwrap();
    let held = dir.join("held");
    fs::rename(&active, &held).unwrap();
    fs::create_dir(&active).unwrap();
    let error = store.rollback(root.path()).unwrap_err();
    assert!(!format!("{error:#}").contains(&root.path().display().to_string()));
    assert_eq!(store.current().catalogue.revision, 2);
    assert_eq!(fs::read(dir.join(PREVIOUS_SNAPSHOT)).unwrap(), previous);
    assert_eq!(fs::read(dir.join(HIGHEST)).unwrap(), highest);
    fs::remove_dir(&active).unwrap();
    fs::rename(held, active).unwrap();
    let reopened = CatalogueStore::new(KEYS);
    assert_eq!(reopened.state(root.path()).revision, 2);
    assert_eq!(reopened.rollback(root.path()).unwrap().revision, 1);
}

#[tokio::test]
async fn restart_recovers_an_interrupted_swap_before_reading_the_cache() {
    let _history = historical_channel();
    let root = tempfile::tempdir().unwrap();
    let store = CatalogueStore::new(KEYS);
    store.check(root.path(), false, true, newer).await.unwrap();
    let dir = cache_dir(root.path());
    let pending = dir.join(PENDING);
    fs::create_dir(&pending).unwrap();
    for name in [PREVIOUS_SNAPSHOT, HIGHEST] {
        fs::copy(dir.join(name), pending.join(name)).unwrap();
    }
    fs::copy(dir.join(PREVIOUS_SNAPSHOT), pending.join(SNAPSHOT)).unwrap();
    fs::copy(dir.join(SNAPSHOT), dir.join(PREVIOUS_SNAPSHOT)).unwrap();
    let reopened = CatalogueStore::new(KEYS);
    assert_eq!(reopened.state(root.path()).revision, 2);
    assert!(!pending.exists());
    assert_eq!(reopened.rollback(root.path()).unwrap().revision, 1);
}
