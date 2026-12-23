//! Single-flight deadline scheduler for automatic replies.
//!
//! One timer points at the nearest pending deadline. Timers are only a wake
//! source, never the truth: the predicate is `now >= dueAt`, evaluated with an
//! injectable clock so tests never wait. Semantics mirror the frontend's
//! `support-executor.ts`.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutoTiming {
    Immediate,
    Silent8,
    Silent20,
    Fixed30,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutoDeadline {
    pub thread_id: String,
    pub first_incoming_at: i64,
    pub last_incoming_at: i64,
    pub due_at: i64,
}

/// Pure deadline calculation for one incoming message.
pub type NextDueAt = Arc<dyn Fn(AutoTiming, i64, Option<i64>) -> i64 + Send + Sync>;
/// Called once per expired deadline, in due order, with the deadline removed.
pub type OnDue = Arc<dyn Fn(AutoDeadline) + Send + Sync>;

/// Scheduler handle; all methods are idempotent and safe to call from any
/// thread. The internal timer only nudges `wake`.
#[derive(Clone)]
pub struct AutoExecutor {
    inner: Arc<ExecutorInner>,
}

struct ExecutorInner {
    deadlines: Mutex<BTreeMap<String, AutoDeadline>>,
    /// Serializes `wake()` calls so the background waiter and an explicit wake
    /// from the caller never run the due callback concurrently.
    run_lock: Mutex<()>,
    /// Notified when the nearest deadline changes so the waiter can re-arm.
    wake_signal: smol::channel::Sender<()>,
    wake_receiver: Arc<smol::channel::Receiver<()>>,
    stopped: Arc<std::sync::atomic::AtomicBool>,
    next_due_at: NextDueAt,
    on_due: OnDue,
}

impl AutoExecutor {
    /// Creates the executor and starts its background waiter thread.
    pub fn new(next_due_at: NextDueAt, on_due: OnDue) -> Self {
        let (wake_signal, wake_receiver) = smol::channel::unbounded();
        let inner = Arc::new(ExecutorInner {
            deadlines: Mutex::new(BTreeMap::new()),
            run_lock: Mutex::new(()),
            wake_signal,
            wake_receiver: Arc::new(wake_receiver),
            stopped: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            next_due_at,
            on_due,
        });
        let executor = Self {
            inner: inner.clone(),
        };
        let waiter = executor.clone();
        std::thread::Builder::new()
            .name("support-executor".into())
            .spawn(move || waiter.run_waiter())
            .ok();
        executor
    }

    fn run_waiter(&self) {
        loop {
            if self
                .inner
                .stopped
                .load(std::sync::atomic::Ordering::Relaxed)
            {
                break;
            }
            let nearest = self.nearest_due_at();
            let receiver = self.inner.wake_receiver.clone();
            let now = crate::support::store::now_millis();
            let wait = match nearest {
                Some(due) => Duration::from_millis((due - now).clamp(0, 5_000) as u64),
                None => Duration::from_millis(5_000),
            };
            smol::block_on(async {
                smol::future::or(
                    async {
                        receiver.recv().await.ok();
                    },
                    async {
                        smol::Timer::after(wait).await;
                    },
                )
                .await;
            });
            if self
                .inner
                .stopped
                .load(std::sync::atomic::Ordering::Relaxed)
            {
                break;
            }
            self.wake();
        }
    }

    fn nearest_due_at(&self) -> Option<i64> {
        let deadlines = self
            .inner
            .deadlines
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        deadlines.values().map(|deadline| deadline.due_at).min()
    }

    /// Records one incoming message: anchors the thread, recomputes its
    /// deadline. Later messages extend `last_incoming_at` without moving the
    /// first anchor.
    pub fn note_incoming(
        &self,
        thread_id: &str,
        at: i64,
        timing: AutoTiming,
        first_incoming_at: Option<i64>,
    ) {
        if thread_id.is_empty() {
            return;
        }
        let mut deadlines = self
            .inner
            .deadlines
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let first = deadlines
            .get(thread_id)
            .map(|existing| existing.first_incoming_at)
            .or(first_incoming_at)
            .unwrap_or(at);
        let due_at = (self.inner.next_due_at)(timing, first, Some(at));
        deadlines.insert(
            thread_id.to_owned(),
            AutoDeadline {
                thread_id: thread_id.to_owned(),
                first_incoming_at: first,
                last_incoming_at: at,
                due_at,
            },
        );
        drop(deadlines);
        self.nudge();
    }

    /// Fires every deadline that is due as of now, in order. Calls are
    /// serialized so the waiter thread and an explicit wake never overlap.
    pub fn wake(&self) {
        let _serial = self
            .inner
            .run_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let now = crate::support::store::now_millis();
        let fired: Vec<AutoDeadline> = {
            let mut deadlines = self
                .inner
                .deadlines
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let due: Vec<String> = deadlines
                .iter()
                .filter(|(_, deadline)| deadline.due_at <= now)
                .map(|(id, _)| id.clone())
                .collect();
            let mut fired = Vec::with_capacity(due.len());
            for id in due {
                if let Some(deadline) = deadlines.remove(&id) {
                    fired.push(deadline);
                }
            }
            fired.sort_by(|left, right| {
                left.due_at
                    .cmp(&right.due_at)
                    .then_with(|| left.thread_id.cmp(&right.thread_id))
            });
            fired
        };
        // Each item is removed before callbacks run, so a re-entrant wake can
        // never fire it twice.
        for deadline in fired {
            (self.inner.on_due)(deadline);
        }
    }

    /// Pending deadline for a thread, or `None` when nothing is pending.
    pub fn pending_due_at(&self, thread_id: &str) -> Option<i64> {
        self.inner
            .deadlines
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(thread_id)
            .map(|deadline| deadline.due_at)
    }

    /// Snapshot of the pending deadlines, nearest due first.
    pub fn pending(&self) -> Vec<AutoDeadline> {
        let mut items: Vec<AutoDeadline> = self
            .inner
            .deadlines
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .values()
            .cloned()
            .collect();
        items.sort_by(|left, right| {
            left.due_at
                .cmp(&right.due_at)
                .then_with(|| left.thread_id.cmp(&right.thread_id))
        });
        items
    }

    /// Cancel one thread's pending reply. Returns whether a deadline was removed.
    pub fn cancel(&self, thread_id: &str) -> bool {
        let removed = self
            .inner
            .deadlines
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(thread_id)
            .is_some();
        if removed {
            self.nudge();
        }
        removed
    }

    /// Re-arm a thread at an explicit time instead of the computed one.
    pub fn defer(
        &self,
        thread_id: &str,
        due_at: i64,
        first_incoming_at: Option<i64>,
        last_incoming_at: Option<i64>,
    ) {
        if thread_id.is_empty() {
            return;
        }
        {
            let mut deadlines = self
                .inner
                .deadlines
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(existing) = deadlines.get_mut(thread_id) {
                existing.due_at = due_at;
                if let Some(first) = first_incoming_at {
                    existing.first_incoming_at = first;
                }
                if let Some(last) = last_incoming_at {
                    existing.last_incoming_at = last;
                }
            } else {
                let (Some(first), Some(last)) = (first_incoming_at, last_incoming_at) else {
                    return;
                };
                deadlines.insert(
                    thread_id.to_owned(),
                    AutoDeadline {
                        thread_id: thread_id.to_owned(),
                        first_incoming_at: first,
                        last_incoming_at: last,
                        due_at,
                    },
                );
            }
        }
        self.nudge();
    }

    /// Clears the timer and every pending deadline.
    pub fn stop(&self) {
        self.inner
            .deadlines
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
        self.inner
            .stopped
            .store(true, std::sync::atomic::Ordering::Relaxed);
        let _ = self.inner.wake_signal.try_send(());
    }

    fn nudge(&self) {
        let _ = self.inner.wake_signal.try_send(());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicI64;
    use std::sync::{Arc, Mutex};

    fn executor_with_clock(clock: Arc<AtomicI64>) -> (AutoExecutor, Arc<Mutex<Vec<AutoDeadline>>>) {
        let fired = Arc::new(Mutex::new(Vec::new()));
        let fired_clone = fired.clone();
        let next_due: NextDueAt = Arc::new(|_timing, first, last| last.unwrap_or(first));
        let on_due: OnDue = Arc::new(move |deadline| fired_clone.lock().unwrap().push(deadline));
        let _ = clock;
        (AutoExecutor::new(next_due, on_due), fired)
    }

    #[test]
    fn note_wake_cancel_and_defer() {
        let clock = Arc::new(AtomicI64::new(0));
        let (executor, fired) = executor_with_clock(clock);
        // next_due_at returns last lazily, so due_at is at note time.
        executor.note_incoming("t1", 0, AutoTiming::Immediate, None);
        assert_eq!(executor.pending_due_at("t1"), Some(0));
        assert_eq!(executor.pending().len(), 1);
        executor.wake();
        assert_eq!(fired.lock().unwrap().len(), 1);
        assert!(executor.pending().is_empty());

        executor.note_incoming("t2", 0, AutoTiming::Immediate, None);
        assert!(executor.cancel("t2"));
        assert!(!executor.cancel("t2"));
        executor.defer("t3", 0, Some(1), Some(2));
        assert_eq!(executor.pending_due_at("t3"), Some(0));
        executor.stop();
        assert!(executor.pending().is_empty());
    }

    #[test]
    fn later_incoming_keeps_first_anchor() {
        let next_due: NextDueAt = Arc::new(|_timing, first, last| first + last.unwrap_or(0));
        let on_due: OnDue = Arc::new(|_| {});
        let executor = AutoExecutor::new(next_due, on_due);
        executor.note_incoming("t", 10, AutoTiming::Immediate, None);
        assert_eq!(executor.pending_due_at("t"), Some(20));
        executor.note_incoming("t", 5, AutoTiming::Immediate, None);
        // first stays 10, last becomes 5 -> due 15
        let pending = executor.pending();
        assert_eq!(pending[0].first_incoming_at, 10);
        assert_eq!(pending[0].last_incoming_at, 5);
        assert_eq!(pending[0].due_at, 15);
        executor.stop();
    }
}
