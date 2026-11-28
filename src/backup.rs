//! Debounced KV backup scheduling: any change marks a user dirty, and each user is
//! flushed at most once per `interval`. The first change after a quiet period is
//! flushed immediately, so a reboot loses at most roughly one interval of data.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

pub struct Debouncer {
    interval: Duration,
    last: HashMap<i64, Instant>,
    dirty: HashSet<i64>,
}

impl Debouncer {
    pub fn new(interval: Duration) -> Debouncer {
        Debouncer {
            interval,
            last: HashMap::new(),
            dirty: HashSet::new(),
        }
    }

    pub fn mark(&mut self, chat_id: i64) {
        self.dirty.insert(chat_id);
    }

    /// Every user with unsent changes, regardless of the interval (used on shutdown).
    pub fn take_all(&mut self) -> Vec<i64> {
        self.dirty.drain().collect()
    }

    /// Users that should be uploaded now. Returned users are no longer dirty;
    /// call `mark` again if the upload fails (it will be retried after `interval`).
    pub fn due(&mut self, now: Instant) -> Vec<i64> {
        let ready: Vec<i64> = self
            .dirty
            .iter()
            .copied()
            .filter(|id| {
                self.last
                    .get(id)
                    .is_none_or(|t| now.duration_since(*t) >= self.interval)
            })
            .collect();
        for id in &ready {
            self.dirty.remove(id);
            self.last.insert(*id, now);
        }
        ready
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_change_flushes_immediately_then_rate_limits() {
        let t0 = Instant::now();
        let mut d = Debouncer::new(Duration::from_secs(60));
        d.mark(1);
        assert_eq!(d.due(t0), vec![1]);
        // changed again 10s later: held back
        d.mark(1);
        assert!(d.due(t0 + Duration::from_secs(10)).is_empty());
        // still dirty, flushed once the interval has passed
        assert_eq!(d.due(t0 + Duration::from_secs(60)), vec![1]);
        // nothing dirty -> nothing due
        assert!(d.due(t0 + Duration::from_secs(200)).is_empty());
    }

    #[test]
    fn take_all_returns_every_dirty_user_ignoring_interval() {
        let t0 = Instant::now();
        let mut d = Debouncer::new(Duration::from_secs(60));
        d.mark(1);
        assert_eq!(d.due(t0), vec![1]);
        d.mark(1);
        d.mark(2);
        let mut all = d.take_all();
        all.sort();
        assert_eq!(all, vec![1, 2]);
        assert!(d.take_all().is_empty());
    }

    #[test]
    fn users_are_independent_and_failed_upload_retries_after_interval() {
        let t0 = Instant::now();
        let mut d = Debouncer::new(Duration::from_secs(60));
        d.mark(1);
        assert_eq!(d.due(t0), vec![1]);
        d.mark(2);
        assert_eq!(d.due(t0 + Duration::from_secs(1)), vec![2]); // user 2 not blocked by user 1
        d.mark(1); // simulate failure re-mark
        assert!(d.due(t0 + Duration::from_secs(30)).is_empty());
        assert_eq!(d.due(t0 + Duration::from_secs(61)), vec![1]);
    }
}
