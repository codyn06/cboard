//! Pure, webview-independent update-check state and the single serialised check routine shared by
//! the background timer, the manual "Check now" command, the tray item and `install_update`.

use serde::Serialize;
use std::{
    future::Future,
    sync::Mutex,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub const DEFAULT_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
pub const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
/// How soon to retry after a failed check (capped at the regular interval).
pub const RETRY_AFTER_FAILURE: Duration = Duration::from_secs(5 * 60);
const INTERVAL_ENV: &str = "CBOARD_UPDATE_INTERVAL_SECS";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UpdateInfo {
    pub version: String,
    pub body: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum UpdateResult {
    UpToDate,
    Available(UpdateInfo),
    Failed(String),
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct UpdateStatus {
    /// Unix milliseconds; `None` until the first check finishes.
    pub last_checked: Option<u64>,
    pub last_result: Option<UpdateResult>,
    /// Message of the most recent check if it failed; cleared by the next success. Kept apart from
    /// `last_result` so a known `Available` update survives a failed re-check.
    pub last_error: Option<String>,
}

pub struct CheckOutcome<T> {
    pub status: UpdateStatus,
    /// Whatever the checker returned alongside the info (the updater's `Update` handle); `None`
    /// when the cached status was reused.
    pub payload: Option<T>,
    /// False when a concurrent check finished while we waited and its result was reused.
    pub fresh: bool,
    /// Set when this check failed, even if `status.last_result` still holds a known update.
    pub error: Option<String>,
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// Milliseconds until the next check is due. A clock that went backwards (`now < last`) counts as
/// due, otherwise a large backwards jump would silence checks until the clock catches up.
pub fn next_due(last: Option<u64>, now: u64, interval: Duration, last_failed: bool) -> Duration {
    let interval = if last_failed {
        interval.min(RETRY_AFTER_FAILURE)
    } else {
        interval
    };
    let Some(last) = last else {
        return Duration::ZERO;
    };
    if now < last {
        return Duration::ZERO;
    }
    let elapsed = Duration::from_millis(now - last);
    interval.saturating_sub(elapsed)
}

pub fn interval_from_env() -> Duration {
    parse_interval(std::env::var(INTERVAL_ENV).ok().as_deref())
}

fn parse_interval(raw: Option<&str>) -> Duration {
    raw.and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|secs| *secs > 0)
        .map_or(DEFAULT_INTERVAL, Duration::from_secs)
}

#[derive(Default)]
struct Inner {
    status: UpdateStatus,
    /// Bumped per finished check so a waiter can tell one finished while it queued, independent of
    /// clock granularity.
    generation: u64,
}

#[derive(Default)]
pub struct UpdateCore {
    // tokio's mutex is not poisoned by a panicking holder and its guard releases on drop.
    lock: tokio::sync::Mutex<()>,
    inner: Mutex<Inner>,
}

impl UpdateCore {
    pub fn status(&self) -> UpdateStatus {
        self.lock_inner().status.clone()
    }

    fn lock_inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Runs `checker` under the shared lock with a timeout. With `reuse_fresh`, a caller that had
    /// to wait returns the cached status when another check completed meanwhile (no network call).
    pub async fn check<T, F, Fut>(
        &self,
        reuse_fresh: bool,
        timeout: Duration,
        checker: F,
    ) -> CheckOutcome<T>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<Option<(UpdateInfo, T)>, String>>,
    {
        let seen = self.lock_inner().generation;
        let _guard = self.lock.lock().await;
        if reuse_fresh {
            let inner = self.lock_inner();
            if inner.generation != seen {
                return CheckOutcome {
                    status: inner.status.clone(),
                    payload: None,
                    fresh: false,
                    error: inner.status.last_error.clone(),
                };
            }
        }

        let outcome = tokio::time::timeout(timeout, checker())
            .await
            .unwrap_or_else(|_| Err("timed out".to_owned()));
        let mut inner = self.lock_inner();
        let (result, payload, error) = match outcome {
            Ok(Some((info, payload))) => (UpdateResult::Available(info), Some(payload), None),
            Ok(None) => (UpdateResult::UpToDate, None, None),
            Err(msg) => {
                eprintln!("cboard-desktop: update check failed: {msg}");
                // A failed re-check says nothing about a release we already know about.
                let result = match &inner.status.last_result {
                    Some(known @ UpdateResult::Available(_)) => known.clone(),
                    _ => UpdateResult::Failed(msg.clone()),
                };
                (result, None, Some(msg))
            }
        };
        inner.status = UpdateStatus {
            last_checked: Some(now_ms()),
            last_result: Some(result),
            last_error: error.clone(),
        };
        inner.generation += 1;
        CheckOutcome {
            status: inner.status.clone(),
            payload,
            fresh: true,
            error,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    fn info(v: &str) -> UpdateInfo {
        UpdateInfo {
            version: v.to_owned(),
            body: None,
        }
    }

    #[test]
    fn next_due_waits_out_the_remaining_interval() {
        let h6 = Duration::from_secs(6 * 3600);
        assert_eq!(next_due(None, 5, h6, false), Duration::ZERO);
        assert_eq!(next_due(Some(1_000), 1_000, h6, false), h6);
        assert_eq!(
            next_due(Some(1_000), 3_000, h6, false),
            h6 - Duration::from_secs(2)
        );
        assert_eq!(
            next_due(Some(0), 6 * 3600 * 1000, h6, false),
            Duration::ZERO
        );
    }

    #[test]
    fn next_due_retries_a_failure_sooner_but_never_later_than_the_interval() {
        let h6 = Duration::from_secs(6 * 3600);
        assert_eq!(next_due(Some(1_000), 1_000, h6, true), RETRY_AFTER_FAILURE);
        assert_eq!(next_due(Some(0), 5 * 60 * 1000, h6, true), Duration::ZERO);
        let short = Duration::from_secs(60);
        assert_eq!(next_due(Some(1_000), 1_000, short, true), short);
    }

    #[test]
    fn next_due_treats_a_backwards_clock_as_due() {
        assert_eq!(
            next_due(Some(10_000), 5_000, DEFAULT_INTERVAL, false),
            Duration::ZERO
        );
    }

    #[test]
    fn interval_env_parsing_falls_back_to_default() {
        assert_eq!(parse_interval(None), DEFAULT_INTERVAL);
        assert_eq!(parse_interval(Some("abc")), DEFAULT_INTERVAL);
        assert_eq!(parse_interval(Some("0")), DEFAULT_INTERVAL);
        assert_eq!(parse_interval(Some(" 15 ")), Duration::from_secs(15));
    }

    #[tokio::test]
    async fn concurrent_callers_share_one_network_call() {
        let core = Arc::new(UpdateCore::default());
        let calls = Arc::new(AtomicUsize::new(0));
        let run = |core: Arc<UpdateCore>, calls: Arc<AtomicUsize>| async move {
            core.check(true, Duration::from_secs(5), || async move {
                calls.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(50)).await;
                Ok(Some((info("9.9.9"), ())))
            })
            .await
        };
        let (a, b) = tokio::join!(
            run(Arc::clone(&core), Arc::clone(&calls)),
            run(Arc::clone(&core), Arc::clone(&calls))
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(a.status, b.status);
        assert!(a.fresh && !b.fresh);
        assert_eq!(
            a.status.last_result,
            Some(UpdateResult::Available(info("9.9.9")))
        );
    }

    #[tokio::test]
    async fn forced_callers_still_get_their_own_check() {
        let core = UpdateCore::default();
        let calls = AtomicUsize::new(0);
        for _ in 0..2 {
            let out = core
                .check(false, Duration::from_secs(5), || async {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Ok(Some((info("1.0.0"), 7_u8)))
                })
                .await;
            assert_eq!(out.payload, Some(7));
        }
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn error_is_recorded_and_releases_the_lock() {
        let core = UpdateCore::default();
        let failed = core
            .check::<(), _, _>(true, Duration::from_secs(5), || async {
                Err("offline".to_owned())
            })
            .await;
        assert_eq!(
            failed.status.last_result,
            Some(UpdateResult::Failed("offline".to_owned()))
        );
        let ok = core
            .check::<(), _, _>(true, Duration::from_secs(5), || async { Ok(None) })
            .await;
        assert_eq!(ok.status.last_result, Some(UpdateResult::UpToDate));
        assert!(ok.fresh);
    }

    #[tokio::test]
    async fn a_failed_check_keeps_a_known_available_update() {
        let core = UpdateCore::default();
        core.check(true, Duration::from_secs(5), || async {
            Ok(Some((info("2.0.0"), ())))
        })
        .await;
        let failed = core
            .check::<(), _, _>(false, Duration::from_secs(5), || async {
                Err("offline".to_owned())
            })
            .await;
        assert_eq!(
            failed.status.last_result,
            Some(UpdateResult::Available(info("2.0.0")))
        );
        assert_eq!(failed.status.last_error.as_deref(), Some("offline"));
        assert_eq!(failed.error.as_deref(), Some("offline"));
        let ok = core
            .check::<(), _, _>(false, Duration::from_secs(5), || async { Ok(None) })
            .await;
        assert_eq!(ok.status.last_result, Some(UpdateResult::UpToDate));
        assert_eq!(ok.status.last_error, None);
        assert_eq!(ok.error, None);
    }

    #[tokio::test]
    async fn a_never_finishing_check_times_out_and_a_later_call_proceeds() {
        let core = UpdateCore::default();
        let hung = core
            .check::<(), _, _>(true, Duration::from_millis(50), || {
                std::future::pending::<Result<Option<(UpdateInfo, ())>, String>>()
            })
            .await;
        assert_eq!(
            hung.status.last_result,
            Some(UpdateResult::Failed("timed out".to_owned()))
        );
        let next = core
            .check::<(), _, _>(true, Duration::from_secs(5), || async { Ok(None) })
            .await;
        assert_eq!(next.status.last_result, Some(UpdateResult::UpToDate));
    }

    #[tokio::test]
    async fn a_panicking_checker_does_not_wedge_the_lock() {
        let core = Arc::new(UpdateCore::default());
        let c = Arc::clone(&core);
        let joined = tokio::spawn(async move {
            c.check::<(), _, _>(true, Duration::from_secs(5), || async {
                panic!("boom");
            })
            .await
        })
        .await;
        assert!(joined.is_err());
        let next = core
            .check::<(), _, _>(true, Duration::from_secs(5), || async { Ok(None) })
            .await;
        assert_eq!(next.status.last_result, Some(UpdateResult::UpToDate));
    }
}
