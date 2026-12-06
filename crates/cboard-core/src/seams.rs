//! Trait seams: the only preparation for a future `cboard-lua` plugin crate (spec section 1).

use crate::{ids::Id, policy::PolicyInput, time::Timestamp};
use std::time::{SystemTime, UNIX_EPOCH};

pub trait Clock: Send + Sync {
    fn now(&self) -> Timestamp;
}

pub trait IdGen: Send + Sync {
    fn new_id(&self) -> Id;
}

/// Observes domain events (for example "contribution applied"). Must not block.
pub trait HookSink: Send + Sync {
    fn emit(&self, event: &str, payload: &str);
}

/// May veto an action the built-in policy allowed. `false` denies; it can never grant.
pub trait PolicyHook: Send + Sync {
    fn allow(&self, input: &PolicyInput<'_>) -> bool;
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        let ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        Timestamp::from_unix_ms(ms)
    }
}

pub struct SystemIdGen;

impl IdGen for SystemIdGen {
    fn new_id(&self) -> Id {
        Id::new_v7()
    }
}

/// Hook that ignores everything; the default until a plugin crate exists.
pub struct NoHooks;

impl HookSink for NoHooks {
    fn emit(&self, _event: &str, _payload: &str) {}
}

impl PolicyHook for NoHooks {
    fn allow(&self, _input: &PolicyInput<'_>) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_clock_is_after_2024() {
        assert!(SystemClock.now().unix_ms() > 1_704_067_200_000);
    }

    #[test]
    fn traits_are_object_safe() {
        let _: Box<dyn Clock> = Box::new(SystemClock);
        let _: Box<dyn IdGen> = Box::new(SystemIdGen);
        let _: Box<dyn HookSink> = Box::new(NoHooks);
        let _: Box<dyn PolicyHook> = Box::new(NoHooks);
    }
}
