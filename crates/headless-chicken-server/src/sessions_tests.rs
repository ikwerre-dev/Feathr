//! Unit and pessimistic concurrency/reaper tests for [`super::Sessions`].

use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use headless_chicken::{Browser, BrowserConfig, Session};

use super::{MAX_SESSIONS, SESSION_IDLE, SESSIONS_PER_CLIENT, Sessions, spawn_reaper};
use crate::limit::ClientAddr;
use crate::shutdown::{ShutdownCoordinator, ShutdownSignal};

fn client_addr(last_octet: u8) -> ClientAddr {
    ClientAddr::from_ip(Ipv4Addr::new(10, 0, 0, last_octet).into())
}

fn new_browser() -> Browser {
    match Browser::new(BrowserConfig::default()) {
        Ok(browser) => browser,
        Err(browser_error) => panic!("failed to create test browser: {browser_error}"),
    }
}

fn insert_session(
    sessions: &Sessions,
    browser: &Browser,
    owner: ClientAddr,
    max_per_client: usize,
) -> String {
    let session = spawn_session(browser);
    let Ok(session_id) = sessions.insert(session, owner, max_per_client) else {
        panic!("insert session failed");
    };
    session_id
}

fn spawn_session(browser: &Browser) -> Session {
    match browser.session() {
        Ok(created) => created,
        Err(session_error) => panic!("failed to start test session: {session_error}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn should_evict_idle_sibling_while_keeping_refreshed_session_alive() {
    let browser = new_browser();
    let sessions = Arc::new(Sessions::new(Duration::from_millis(90)));
    let owner = client_addr(1);
    let active_id = insert_session(&sessions, &browser, owner, MAX_SESSIONS);
    let stale_id = insert_session(&sessions, &browser, owner, MAX_SESSIONS);
    let coordinator = ShutdownCoordinator::new();
    let reaper = spawn_reaper(
        Arc::downgrade(&sessions),
        Duration::from_millis(15),
        coordinator.signal(),
    );

    tokio::time::sleep(Duration::from_millis(55)).await;
    assert!(sessions.get(&active_id, Some(owner)).is_ok());

    tokio::time::sleep(Duration::from_millis(65)).await;
    assert_eq!(sessions.len(), 1);
    assert!(sessions.get(&stale_id, Some(owner)).is_err());
    assert!(sessions.get(&active_id, Some(owner)).is_ok());

    coordinator.trigger();
    let joined = tokio::time::timeout(Duration::from_millis(200), reaper).await;
    assert!(joined.is_ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn should_not_refresh_idle_deadline_when_foreign_client_probes_session() {
    let browser = new_browser();
    let sessions = Sessions::new(Duration::from_millis(90));
    let owner = client_addr(1);
    let stranger = client_addr(2);
    let session_id = insert_session(&sessions, &browser, owner, MAX_SESSIONS);

    tokio::time::sleep(Duration::from_millis(55)).await;
    let Err(foreign_error) = sessions.get(&session_id, Some(stranger)) else {
        panic!("stranger must not access owner session");
    };
    let Err(missing_error) = sessions.get("nonexistent-session-id", Some(stranger)) else {
        panic!("missing session must fail");
    };
    assert_eq!(foreign_error.status, missing_error.status);
    assert_eq!(foreign_error.body.code, missing_error.body.code);
    assert_eq!(foreign_error.body.message, missing_error.body.message);
    assert!(!sessions.remove(&session_id, Some(stranger)));
    assert_eq!(sessions.len(), 1);

    // Because the stranger's probe did not refresh `last_used`, the session expires on schedule.
    tokio::time::sleep(Duration::from_millis(55)).await;
    assert_eq!(sessions.evict_idle(), 1);
    assert_eq!(sessions.len(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn should_free_per_client_quota_after_reaper_evicts_expired_sessions() {
    let browser = new_browser();
    let sessions = Arc::new(Sessions::new(Duration::from_millis(60)));
    let owner = client_addr(3);
    for _ in 0..SESSIONS_PER_CLIENT {
        insert_session(&sessions, &browser, owner, SESSIONS_PER_CLIENT);
    }
    let blocked = sessions.insert(spawn_session(&browser), owner, SESSIONS_PER_CLIENT);
    assert!(blocked.is_err());

    let coordinator = ShutdownCoordinator::new();
    let reaper = spawn_reaper(
        Arc::downgrade(&sessions),
        Duration::from_millis(15),
        coordinator.signal(),
    );
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(sessions.len(), 0);
    assert!(
        sessions
            .insert(spawn_session(&browser), owner, SESSIONS_PER_CLIENT)
            .is_ok()
    );

    coordinator.trigger();
    assert!(
        tokio::time::timeout(Duration::from_millis(200), reaper)
            .await
            .is_ok()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn should_enforce_session_caps_under_concurrent_inserts() {
    let browser = new_browser();
    let sessions = Arc::new(Sessions::new(SESSION_IDLE));
    let mut handles = Vec::new();
    for task_index in 0..24u8 {
        let task_browser = browser.clone();
        let task_sessions = Arc::clone(&sessions);
        let owner = client_addr((task_index % 8) + 1);
        handles.push(tokio::spawn(async move {
            task_sessions.insert(spawn_session(&task_browser), owner, SESSIONS_PER_CLIENT)
        }));
    }

    let mut created_count = 0usize;
    let mut rejected_count = 0usize;
    for handle in handles {
        let outcome = match handle.await {
            Ok(insert_result) => insert_result,
            Err(join_error) => panic!("worker panicked: {join_error}"),
        };
        match outcome {
            Ok(_) => created_count += 1,
            Err(api_error) => {
                assert_eq!(api_error.status, StatusCode::TOO_MANY_REQUESTS);
                assert_eq!(api_error.body.code, "too_many_sessions");
                rejected_count += 1;
            }
        }
    }
    assert_eq!(created_count, MAX_SESSIONS);
    assert_eq!(rejected_count, 24 - MAX_SESSIONS);
    assert_eq!(sessions.clear(), MAX_SESSIONS);
}

#[tokio::test]
async fn should_stop_reaper_immediately_on_shutdown_despite_long_interval() {
    let sessions = Arc::new(Sessions::new(SESSION_IDLE));
    let coordinator = ShutdownCoordinator::new();
    let reaper = spawn_reaper(
        Arc::downgrade(&sessions),
        Duration::from_secs(60),
        coordinator.signal(),
    );
    coordinator.trigger();
    let finished = tokio::time::timeout(Duration::from_millis(200), reaper).await;
    assert!(
        finished.is_ok(),
        "reaper waited for tick instead of shutdown"
    );
}

#[tokio::test]
async fn should_stop_reaper_when_sessions_store_is_dropped() {
    let sessions = Arc::new(Sessions::new(SESSION_IDLE));
    let reaper = spawn_reaper(
        Arc::downgrade(&sessions),
        Duration::from_millis(15),
        ShutdownSignal::never(),
    );
    drop(sessions);
    let finished = tokio::time::timeout(Duration::from_millis(200), reaper).await;
    assert!(finished.is_ok(), "reaper leaked after Sessions dropped");
}

#[tokio::test(flavor = "multi_thread")]
async fn should_recover_after_mutex_poisoning() {
    let sessions = Arc::new(Sessions::new(SESSION_IDLE));
    let poisoned_ref = Arc::clone(&sessions);
    let panic_join = std::thread::spawn(move || {
        let _guard = poisoned_ref.entries.lock();
        panic!("simulated panic while holding session lock");
    })
    .join();
    assert!(panic_join.is_err());

    assert_eq!(sessions.evict_idle(), 0);
    assert_eq!(sessions.clear(), 0);
    let browser = new_browser();
    let inserted = sessions.insert(spawn_session(&browser), client_addr(7), MAX_SESSIONS);
    assert!(inserted.is_ok());
}
