//! Branch/SHA freshness of the synced code graph, and which node states are no longer current.
//! Pure: callers run Git and pass the answers in (D-13: deterministic only).

/// How the synced code commit relates to the reader's `HEAD`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncStatus {
    Fresh,
    Stale,
    WorktreeMismatch,
}

impl SyncStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fresh => "fresh",
            Self::Stale => "stale",
            Self::WorktreeMismatch => "worktree_mismatch",
        }
    }
}

/// INV: `None` when either commit is empty; `is_ancestor` (is `synced` an ancestor of `head`?) is
/// asked only when the commits differ, and an unknown answer is `Stale`.
pub fn classify(
    synced: &str,
    head: &str,
    is_ancestor: impl FnOnce() -> Option<bool>,
) -> Option<SyncStatus> {
    let (synced, head) = (
        synced.trim().to_ascii_lowercase(),
        head.trim().to_ascii_lowercase(),
    );
    if synced.is_empty() || head.is_empty() {
        return None;
    }
    // Either side may be an abbreviated SHA.
    Some(if head.starts_with(&synced) || synced.starts_with(&head) {
        SyncStatus::Fresh
    } else if is_ancestor() == Some(false) {
        SyncStatus::WorktreeMismatch
    } else {
        SyncStatus::Stale
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_same_behind_diverged_and_unknown() {
        let never = || panic!("ancestry is not needed for the same commit");
        assert_eq!(
            classify("abc1234", "ABC1234def", never),
            Some(SyncStatus::Fresh)
        );
        assert_eq!(
            classify("aaaaaaa", "bbbbbbb", || Some(true)),
            Some(SyncStatus::Stale)
        );
        assert_eq!(
            classify("aaaaaaa", "bbbbbbb", || Some(false)),
            Some(SyncStatus::WorktreeMismatch)
        );
        assert_eq!(
            classify("aaaaaaa", "bbbbbbb", || None),
            Some(SyncStatus::Stale)
        );
        assert_eq!(classify("", "bbbbbbb", || None), None);
        assert_eq!(classify("aaaaaaa", " ", || None), None);
    }
}
