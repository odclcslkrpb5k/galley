//! When a changed file is read again (docs/plan.md §4.5, "As built in M6"): soon after what ends a
//! save, later after a bare write (a slow writer may still be at it), and never later than
//! `MAX_WAIT` after the first change, so a file rewritten continuously still reloads.

use std::time::{Duration, Instant};

/// After an event that ends a save (closed, created, renamed in, deleted).
const SETTLE: Duration = Duration::from_millis(200);
/// After a bare write: the writer may still be writing (`./generate > README.md` wrote, then
/// paused half a second, in the M6 review).
const SETTLE_WRITING: Duration = Duration::from_secs(2);
/// The most a reload waits after the first change it is for.
const MAX_WAIT: Duration = Duration::from_secs(1);
/// How long before an empty file that replaced text is read again.
pub const CONFIRM_EMPTY: Duration = Duration::from_millis(500);

/// What a change event means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// A save has ended (closed, created, renamed in), or the file is gone.
    Done,
    /// Written; more may come.
    Writing,
}

/// How long until the reload, after a change of kind `change` at `now`, the first change it
/// waits for having come at `first`.
#[must_use]
pub fn delay(change: Change, first: Instant, now: Instant) -> Duration {
    let settle = match change {
        Change::Done => SETTLE,
        Change::Writing => SETTLE_WRITING,
    };
    settle.min((first + MAX_WAIT).saturating_duration_since(now))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_save_reloads_soon_a_bare_write_later_and_neither_waits_long() {
        let first = Instant::now();
        let at = |ms| first + Duration::from_millis(ms);
        // The first change.
        assert_eq!(delay(Change::Done, first, first), SETTLE);
        assert_eq!(delay(Change::Writing, first, first), MAX_WAIT);
        // Later changes: at most MAX_WAIT after the first.
        assert_eq!(delay(Change::Done, first, at(300)), SETTLE);
        assert_eq!(
            delay(Change::Done, first, at(900)),
            Duration::from_millis(100)
        );
        assert_eq!(
            delay(Change::Writing, first, at(400)),
            Duration::from_millis(600)
        );
        assert_eq!(delay(Change::Writing, first, at(1500)), Duration::ZERO);
    }
}
