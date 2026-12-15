use std::{
    collections::BTreeMap,
    sync::Arc,
    task::{Context, Poll, Waker},
    time::Duration,
};

use compio_log::{debug, instrument};

use super::{Clock, Instant};
use crate::ContextExt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct TimerKey {
    deadline: Instant,
    generation: u64,
}

#[derive(Debug)]
pub(crate) struct TimerRuntime {
    generation: u64,
    wheel: BTreeMap<TimerKey, Option<Waker>>,
    clock: Option<Arc<dyn Clock>>,
}

impl TimerRuntime {
    pub fn new(clock: Option<Arc<dyn Clock>>) -> Self {
        Self {
            generation: 0,
            wheel: BTreeMap::default(),
            clock,
        }
    }

    pub fn now(&self) -> Instant {
        match &self.clock {
            Some(clock) => Instant::from_std(clock.now()),
            None => Instant::from_std(std::time::Instant::now()),
        }
    }

    /// Insert a new timer. If the deadline is in the past, return `None`.
    pub fn insert(&mut self, deadline: Instant) -> Option<TimerKey> {
        if deadline <= self.now() {
            return None;
        }
        let key = TimerKey {
            deadline,
            generation: self.generation,
        };
        self.wheel.insert(key, None);

        self.generation = self
            .generation
            .checked_add(1)
            .expect("too many timers created");

        Some(key)
    }

    /// Cancel a timer.
    pub fn cancel(&mut self, key: &TimerKey) {
        self.wheel.remove(key);
    }

    /// Get the minimum timeout duration for the next poll.
    pub fn min_timeout(&self) -> Option<Duration> {
        self.wheel.first_key_value().map(|(key, _)| {
            let now = self.now();
            key.deadline.saturating_duration_since(now)
        })
    }

    /// Wake all the timer futures that have reached their deadline.
    pub fn wake(&mut self) {
        if self.wheel.is_empty() {
            return;
        }

        let now = self.now();
        let due = ..=TimerKey {
            deadline: now,
            generation: u64::MAX,
        };

        let expired = self.wheel.extract_if(due, |_, _| true);
        for (_, w) in expired {
            if let Some(w) = w {
                w.wake();
            }
        }
    }

    pub fn poll_timer(&mut self, cx: &mut Context<'_>, key: &TimerKey) -> Poll<()> {
        instrument!(compio_log::Level::DEBUG, "poll_timer", ?cx, ?key);
        let Some(slot) = self.wheel.get_mut(key) else {
            debug!("ready");
            return Poll::Ready(());
        };

        debug!("pending");
        // Timers only need the wake target, not I/O submission metadata.
        let waker = cx.get_waker();
        match slot {
            Some(current) => current.clone_from(waker),
            None => *slot = Some(waker.clone()),
        }
        Poll::Pending
    }
}
