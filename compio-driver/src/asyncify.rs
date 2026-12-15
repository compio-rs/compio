use std::{
    fmt,
    sync::{Arc, Mutex},
    time::Duration,
};

use flume::{Receiver, Sender, unbounded};

/// An error that may be emitted when all worker threads are busy.
///
/// It simply contains the dispatchable value with a convenient [`fmt::Debug`]
/// and [`fmt::Display`] implementation.
#[derive(Copy, Clone, PartialEq, Eq)]
pub struct DispatchError<T>(pub T);

impl<T> DispatchError<T> {
    /// Consume the error, yielding the dispatchable that failed to be sent.
    pub fn into_inner(self) -> T {
        self.0
    }
}

impl<T> fmt::Debug for DispatchError<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        "DispatchError(..)".fmt(f)
    }
}

impl<T> fmt::Display for DispatchError<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        "all threads are busy".fmt(f)
    }
}

impl<T> std::error::Error for DispatchError<T> {}

type BoxedDispatchable = Box<dyn Dispatchable + Send>;

/// A trait for dispatching a closure.
///
/// Used by [`AsyncifyPool`] to run closures in other threads.
///
/// It's implemented for all `FnOnce() + Send + 'static` but may also be
/// implemented for any other types that are `Send` and `'static`.
pub trait Dispatchable: Send + 'static {
    /// Run the dispatchable
    fn run(self: Box<Self>);
}

impl<F> Dispatchable for F
where
    F: FnOnce() + Send + 'static,
{
    fn run(self: Box<Self>) {
        (*self)()
    }
}

#[derive(Debug, Default)]
struct WorkerState {
    count: usize,
    outstanding: usize,
}

#[derive(Debug)]
struct Workers {
    state: Mutex<WorkerState>,
    limit: usize,
    timeout: Duration,
}

impl Workers {
    fn spawn(self: &Arc<Self>, receiver: &Receiver<BoxedDispatchable>) {
        let workers = self.clone();
        let receiver = receiver.clone();
        std::thread::spawn(move || {
            let _guard = WorkerGuard {
                workers: &workers,
                receiver: &receiver,
            };
            while let Ok(f) = receiver.recv_timeout(workers.timeout) {
                let _job = JobGuard(&workers);
                f.run();
            }
        });
    }
}

struct JobGuard<'a>(&'a Workers);

impl Drop for JobGuard<'_> {
    fn drop(&mut self) {
        self.0.state.lock().unwrap().outstanding -= 1;
    }
}

struct WorkerGuard<'a> {
    workers: &'a Arc<Workers>,
    receiver: &'a Receiver<BoxedDispatchable>,
}

impl Drop for WorkerGuard<'_> {
    fn drop(&mut self) {
        let mut state = self.workers.state.lock().unwrap();
        // A submission may have queued work just as this worker exited.
        // Transfer its slot if there is still work to drain.
        if self.receiver.is_empty() {
            state.count -= 1;
        } else {
            self.workers.spawn(self.receiver);
        }
    }
}

/// A thread pool to perform blocking operations in other threads.
#[derive(Debug, Clone)]
pub struct AsyncifyPool {
    sender: Sender<BoxedDispatchable>,
    receiver: Receiver<BoxedDispatchable>,
    workers: Arc<Workers>,
}

impl AsyncifyPool {
    /// Create [`AsyncifyPool`] with thread number limit and channel receive
    /// timeout.
    pub fn new(thread_limit: usize, recv_timeout: Duration) -> Self {
        let (sender, receiver) = unbounded();
        Self {
            sender,
            receiver,
            workers: Arc::new(Workers {
                state: Mutex::default(),
                limit: thread_limit,
                timeout: recv_timeout,
            }),
        }
    }

    /// Send a dispatchable to a worker thread.
    ///
    /// Returns the original dispatchable if all worker slots are occupied.
    ///
    /// # Panics
    ///
    /// Panics if the pool's thread limit is zero.
    pub fn dispatch<D: Dispatchable>(&self, f: D) -> Result<(), DispatchError<D>> {
        let mut state = self.lock_workers();
        if state.outstanding >= self.workers.limit {
            return Err(DispatchError(f));
        }
        self.submit(&mut state, f);
        Ok(())
    }

    pub(crate) fn enqueue(&self, f: impl Dispatchable) {
        self.submit(&mut self.lock_workers(), f);
    }

    fn lock_workers(&self) -> std::sync::MutexGuard<'_, WorkerState> {
        assert!(
            self.workers.limit > 0,
            "the thread pool is needed but no worker thread is running"
        );
        self.workers.state.lock().unwrap()
    }

    fn submit(&self, state: &mut WorkerState, f: impl Dispatchable) {
        self.sender
            .send(Box::new(f))
            .expect("the pool owns a receiver");
        state.outstanding += 1;
        if state.count < self.workers.limit && state.outstanding > state.count {
            self.workers.spawn(&self.receiver);
            state.count += 1;
        }
    }
}
