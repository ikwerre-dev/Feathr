//! How long a page's scripts may run.

use std::cell::Cell;
use std::time::{Duration, Instant};

use cpu_time::ThreadTime;

/// How many times the budget may pass on the clock when the computer is too
/// busy to run the page.
const PATIENCE: u32 = 3;

/// A budget of processor time. Pages are not cut off for what other programs
/// do, but only up to a point: whoever asked for the page is waiting.
#[derive(Debug)]
pub(crate) struct Budget {
    limit: Cell<Duration>,
    /// What the thread had used when the budget began, where that is known.
    used_before: Cell<Option<ThreadTime>>,
    /// Never before the time the budget can be used up.
    deadline: Cell<Instant>,
    /// Ends the run whatever it used.
    last: Cell<Instant>,
}

impl Budget {
    pub(crate) fn new(limit: Duration) -> Self {
        let now = Instant::now();
        let budget = Self {
            limit: Cell::new(limit),
            used_before: Cell::new(None),
            deadline: Cell::new(now),
            last: Cell::new(now),
        };
        budget.renew(limit);
        budget
    }

    pub(crate) fn renew(&self, limit: Duration) {
        let now = Instant::now();
        self.limit.set(limit);
        self.used_before.set(ThreadTime::try_now().ok());
        self.deadline.set(now + limit);
        self.last.set(now + limit * PATIENCE);
    }

    /// Gives back time spent waiting.
    pub(crate) fn extend(&self, waited: Duration) {
        self.deadline.set(self.deadline.get() + waited);
        self.last.set(self.last.get() + waited);
    }

    /// When to look again whether the budget is used up.
    pub(crate) fn deadline(&self) -> Instant {
        self.deadline.get()
    }

    pub(crate) fn is_used_up(&self) -> bool {
        let now = Instant::now();
        if now < self.deadline.get() {
            return false;
        }
        let used = self
            .used_before
            .get()
            .and_then(|before| before.try_elapsed().ok());
        let left = used.map_or(Duration::ZERO, |used| self.limit.get().saturating_sub(used));
        if left < Duration::from_millis(1) || now >= self.last.get() {
            return true;
        }
        self.deadline.set((now + left).min(self.last.get()));
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_work_counts_until_patience_ends() {
        let limit = Duration::from_millis(60);
        let budget = Budget::new(limit);
        std::thread::sleep(limit + limit / 4);
        assert!(!budget.is_used_up());
        std::thread::sleep(limit * 2);
        assert!(budget.is_used_up());

        budget.renew(limit);
        budget.extend(limit * 3);
        std::thread::sleep(limit * 4);
        assert!(!budget.is_used_up());

        let started = Instant::now();
        budget.renew(limit);
        while !budget.is_used_up() {
            std::hint::spin_loop();
        }
        assert!(started.elapsed() >= limit);
    }
}
