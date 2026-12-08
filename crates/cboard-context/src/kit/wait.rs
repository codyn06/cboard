//! Cold-start wait shared by the kit hooks (brief, check). Port of `scripts/cboard-kit/wait.js`;
//! the implementation is the same one the code-sync client uses (`crate::wake`).

pub use crate::wake::{retry_wake, OnWake, SleepFn, Transient, WakeOptions, WAKE_MESSAGE};
