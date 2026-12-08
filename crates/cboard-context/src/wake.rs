//! Retry while a hosted service wakes.
//! Port of `packages/code-context/src/wake.ts`.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

pub const WAKE_MESSAGE: &str = "hosted service is waking up (up to a minute)";
pub const WAKE_BUDGET_MS: u64 = 90_000;
const DEFAULT_ATTEMPT_MS: u64 = 30_000;

pub type OnWake = Arc<dyn Fn(&str) + Send + Sync>;
pub type SleepFn = Arc<dyn Fn(u64) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// Every field is optional; `None` takes the JS default.
#[derive(Clone, Default)]
pub struct WakeOptions {
    pub budget_ms: Option<u64>,
    pub attempt_ms: Option<u64>,
    pub on_wake: Option<OnWake>,
    pub sleep: Option<SleepFn>,
    /// Milliseconds clock.
    pub now: Option<Arc<dyn Fn() -> u64 + Send + Sync>>,
}

impl std::fmt::Debug for WakeOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WakeOptions")
            .field("budget_ms", &self.budget_ms)
            .field("attempt_ms", &self.attempt_ms)
            .finish_non_exhaustive()
    }
}

/// A failure that may be the service waking: a network error, a timeout or a 5xx.
pub trait Transient {
    fn is_transient(&self) -> bool;
}

fn wall_clock_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Runs `attempt` until it succeeds, fails for good, or the budget is spent (backoff 1 s to 10 s).
pub async fn retry_wake<T, E, F, Fut>(mut attempt: F, options: &WakeOptions) -> Result<T, E>
where
    E: Transient,
    F: FnMut(u64) -> Fut,
    Fut: Future<Output = Result<T, E>>,
{
    let budget = options.budget_ms.unwrap_or(WAKE_BUDGET_MS) as i64;
    let attempt_ms = options.attempt_ms.unwrap_or(DEFAULT_ATTEMPT_MS) as i64;
    let now = || -> i64 {
        options
            .now
            .as_ref()
            .map_or_else(wall_clock_ms, |clock| clock()) as i64
    };
    let start = now();
    let mut delay: i64 = 1000;
    let mut woke = false;
    loop {
        let left = budget - (now() - start);
        match attempt(attempt_ms.min(left).max(1000) as u64).await {
            Ok(value) => return Ok(value),
            Err(error) => {
                if !error.is_transient() || budget - (now() - start) <= delay {
                    return Err(error);
                }
                if !woke {
                    woke = true;
                    match &options.on_wake {
                        Some(on_wake) => on_wake(WAKE_MESSAGE),
                        None => eprintln!("cboard: {WAKE_MESSAGE}"),
                    }
                }
                match &options.sleep {
                    Some(sleep) => sleep(delay as u64).await,
                    None => {
                        tokio::time::sleep(std::time::Duration::from_millis(delay as u64)).await
                    }
                }
                delay = (delay * 2).min(10_000);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Mutex;

    #[derive(Debug, PartialEq)]
    struct E(bool);
    impl Transient for E {
        fn is_transient(&self) -> bool {
            self.0
        }
    }

    /// A virtual clock: sleeping advances it, so the test needs no real time.
    type Fake = (
        WakeOptions,
        Arc<AtomicU64>,
        Arc<Mutex<Vec<u64>>>,
        Arc<Mutex<u32>>,
    );
    fn fake(budget: u64) -> Fake {
        let clock = Arc::new(AtomicU64::new(0));
        let sleeps = Arc::new(Mutex::new(Vec::new()));
        let woke = Arc::new(Mutex::new(0u32));
        let (c1, c2, s, w) = (clock.clone(), clock.clone(), sleeps.clone(), woke.clone());
        let options = WakeOptions {
            budget_ms: Some(budget),
            attempt_ms: None,
            on_wake: Some(Arc::new(move |_| *w.lock().unwrap() += 1)),
            sleep: Some(Arc::new(move |ms| {
                c1.fetch_add(ms, Ordering::SeqCst);
                s.lock().unwrap().push(ms);
                Box::pin(async {})
            })),
            now: Some(Arc::new(move || c2.load(Ordering::SeqCst))),
        };
        (options, clock, sleeps, woke)
    }

    #[tokio::test]
    async fn retries_transient_failures_with_doubling_backoff_and_announces_once() {
        let (options, _clock, sleeps, woke) = fake(90_000);
        let mut calls = 0;
        let result: Result<&str, E> = retry_wake(
            |_| {
                calls += 1;
                let n = calls;
                async move {
                    if n < 5 {
                        Err(E(true))
                    } else {
                        Ok("up")
                    }
                }
            },
            &options,
        )
        .await;
        assert_eq!(result, Ok("up"));
        assert_eq!(*sleeps.lock().unwrap(), vec![1000, 2000, 4000, 8000]);
        assert_eq!(*woke.lock().unwrap(), 1);
    }

    #[tokio::test]
    async fn permanent_failures_and_a_zero_budget_throw_at_once() {
        let (options, _c, sleeps, _w) = fake(90_000);
        let r: Result<(), E> = retry_wake(|_| async { Err(E(false)) }, &options).await;
        assert_eq!(r, Err(E(false)));
        let (zero, _c, sleeps0, woke0) = fake(0);
        let r: Result<(), E> = retry_wake(|_| async { Err(E(true)) }, &zero).await;
        assert_eq!(r, Err(E(true)));
        assert!(sleeps.lock().unwrap().is_empty() && sleeps0.lock().unwrap().is_empty());
        assert_eq!(*woke0.lock().unwrap(), 0);
    }

    #[tokio::test]
    async fn gives_up_when_the_budget_is_spent_and_clamps_the_attempt_timeout() {
        let (options, _c, sleeps, _w) = fake(5_000);
        let mut timeouts = Vec::new();
        let r: Result<(), E> = retry_wake(
            |ms| {
                timeouts.push(ms);
                async { Err(E(true)) }
            },
            &options,
        )
        .await;
        assert_eq!(r, Err(E(true)));
        assert_eq!(*sleeps.lock().unwrap(), vec![1000, 2000]);
        assert_eq!(timeouts, vec![5000, 4000, 2000]);
    }
}
