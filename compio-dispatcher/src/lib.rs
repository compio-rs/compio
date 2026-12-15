//! Multithreading dispatcher.

#![allow(unused_features)]
#![warn(missing_docs)]
#![deny(rustdoc::broken_intra_doc_links)]
#![doc(
    html_logo_url = "https://github.com/compio-rs/compio-logo/raw/refs/heads/master/generated/colored-bold.svg"
)]
#![doc(
    html_favicon_url = "https://github.com/compio-rs/compio-logo/raw/refs/heads/master/generated/colored-bold.svg"
)]

mod error;
mod task;

use std::{
    collections::HashSet,
    io,
    num::NonZeroUsize,
    panic::{AssertUnwindSafe, catch_unwind},
    thread::{self, available_parallelism},
};

use compio_driver::{AsyncifyPool, Callback, Oneshot, ProactorBuilder};
pub use compio_driver::{JoinError, SpawnHandle};
use compio_runtime::{ResumeUnwind, Runtime, SpawnMeta};
use flume::{Sender, unbounded};

pub use crate::error::DispatchError;
use crate::task::Spawning;

/// The dispatcher. It manages the threads and dispatches the tasks.
#[derive(Debug)]
pub struct Dispatcher {
    sender: Sender<Spawning>,
    workers: Vec<SpawnHandle<()>>,
    pool: AsyncifyPool,
}

impl Dispatcher {
    /// Build the dispatcher with builder.
    #[track_caller]
    pub(crate) fn build(builder: DispatcherBuilder) -> io::Result<Self> {
        let DispatcherBuilder {
            nthreads,
            concurrent,
            stack_size,
            mut thread_affinity,
            mut names,
            mut proactor_builder,
        } = builder;
        proactor_builder.force_reuse_thread_pool();
        let pool = proactor_builder.create_or_get_thread_pool();
        let (sender, receiver) = unbounded::<Spawning>();
        // Captured out here, since `#[track_caller]` does not reach into the
        // closures the threads run, and every worker belongs to this call.
        let meta = SpawnMeta::capture().named("dispatcher::worker");

        let mut workers = Vec::with_capacity(nthreads);
        for index in 0..nthreads {
            let proactor_builder = proactor_builder.clone();
            let receiver = receiver.clone();

            let thread_builder = thread::Builder::new();
            let thread_builder = if let Some(s) = stack_size {
                thread_builder.stack_size(s)
            } else {
                thread_builder
            };
            let thread_builder = if let Some(f) = &mut names {
                thread_builder.name(f(index))
            } else {
                thread_builder
            };

            let cpus = if let Some(f) = &mut thread_affinity {
                f(index)
            } else {
                HashSet::new()
            };
            let (handle, callback) = Oneshot.prepare::<()>();
            let worker = move || {
                Runtime::builder()
                    .with_proactor(proactor_builder)
                    .thread_affinity(cpus)
                    .build()
                    .expect("cannot create compio runtime")
                    .block_on_at(
                        async move {
                            while let Ok(spawning) = receiver.recv_async().await {
                                let task = spawning.spawn();
                                if concurrent {
                                    task.detach()
                                } else {
                                    task.await.ok();
                                }
                            }
                        },
                        meta,
                    );
            };
            thread_builder.spawn(move || {
                let result = catch_unwind(AssertUnwindSafe(worker));
                ignore_panic(|| callback(result));
            })?;
            workers.push(handle);
        }

        Ok(Self {
            sender,
            workers,
            pool,
        })
    }

    /// Create the dispatcher with default config.
    #[track_caller]
    pub fn new() -> io::Result<Self> {
        Self::builder().build()
    }

    /// Create a builder to build a dispatcher.
    pub fn builder() -> DispatcherBuilder {
        DispatcherBuilder::default()
    }

    /// Dispatch a task to the threads
    ///
    /// The provided `f` should be [`Send`] because it will be send to another
    /// thread before calling. The returned [`Future`] need not to be [`Send`]
    /// because it will be executed on only one thread.
    ///
    /// # Error
    ///
    /// If all threads have panicked, this method will return an error with the
    /// sent closure.
    #[track_caller]
    pub fn dispatch<F, R>(&self, f: F) -> Result<SpawnHandle<R>, DispatchError<F>>
    where
        F: AsyncFnOnce() -> R + Send + 'static,
        R: Send + 'static,
    {
        let meta = SpawnMeta::capture().named("dispatch");
        Spawning::send(&self.sender, f, meta)
    }

    /// Dispatch a blocking task to the threads.
    ///
    /// Blocking pool of the dispatcher will be obtained from the proactor
    /// builder. So any configuration of the proactor's blocking pool will be
    /// applied to the dispatcher.
    ///
    /// If all workers are busy, the task is queued without waiting.
    ///
    /// # Panics
    ///
    /// Panics if the pool's thread limit is zero.
    pub fn dispatch_blocking<Fn, R>(&self, f: Fn) -> SpawnHandle<R>
    where
        Fn: FnOnce() -> R + Send + 'static,
        R: Send + 'static,
    {
        self.pool.dispatch(f)
    }

    /// Stop the dispatcher and wait for all worker runtimes to shut down.
    ///
    /// This does not wait for thread-local destructors, which may themselves
    /// need the calling runtime to make progress.
    ///
    /// # Panics
    ///
    /// If a worker runtime panicked, resume its panic after all runtimes have
    /// stopped. Task panics are reported through their [`SpawnHandle`]s.
    pub async fn join(self) -> io::Result<()> {
        drop(self.sender);
        let mut result = Ok(());
        for worker in self.workers {
            let Err(error) = worker.await else {
                continue;
            };
            if result.is_ok() {
                result = Err(error);
            } else {
                ignore_panic(|| drop(error));
            }
        }
        result
            .resume_unwind()
            .ok_or_else(|| io::Error::other("dispatcher stopped without a result"))
    }
}

/// A builder for [`Dispatcher`].
pub struct DispatcherBuilder {
    nthreads: usize,
    concurrent: bool,
    stack_size: Option<usize>,
    thread_affinity: Option<Box<dyn FnMut(usize) -> HashSet<usize>>>,
    names: Option<Box<dyn FnMut(usize) -> String>>,
    proactor_builder: ProactorBuilder,
}

impl DispatcherBuilder {
    /// Create a builder with default settings.
    pub fn new() -> Self {
        Self {
            nthreads: available_parallelism().map(|n| n.get()).unwrap_or(1),
            concurrent: true,
            stack_size: None,
            thread_affinity: None,
            names: None,
            proactor_builder: ProactorBuilder::new(),
        }
    }

    /// If execute tasks concurrently. Default to be `true`.
    ///
    /// When set to `false`, tasks are executed sequentially without any
    /// concurrency within the thread.
    pub fn concurrent(mut self, concurrent: bool) -> Self {
        self.concurrent = concurrent;
        self
    }

    /// Set the number of worker threads of the dispatcher. The default value is
    /// the CPU number. If the CPU number could not be retrieved, the
    /// default value is 1.
    pub fn worker_threads(mut self, nthreads: NonZeroUsize) -> Self {
        self.nthreads = nthreads.get();
        self
    }

    /// Set the size of stack of the worker threads.
    pub fn stack_size(mut self, s: usize) -> Self {
        self.stack_size = Some(s);
        self
    }

    /// Set the thread affinity for the dispatcher.
    pub fn thread_affinity(mut self, f: impl FnMut(usize) -> HashSet<usize> + 'static) -> Self {
        self.thread_affinity = Some(Box::new(f));
        self
    }

    /// Provide a function to assign names to the worker threads.
    pub fn thread_names(mut self, f: impl (FnMut(usize) -> String) + 'static) -> Self {
        self.names = Some(Box::new(f) as _);
        self
    }

    /// Set the proactor builder for the inner runtimes.
    pub fn proactor_builder(mut self, builder: ProactorBuilder) -> Self {
        self.proactor_builder = builder;
        self
    }

    /// Build the [`Dispatcher`].
    #[track_caller]
    pub fn build(self) -> io::Result<Dispatcher> {
        Dispatcher::build(self)
    }
}

impl Default for DispatcherBuilder {
    fn default() -> Self {
        Self::new()
    }
}

fn ignore_panic(f: impl FnOnce()) {
    if let Err(panic) = catch_unwind(AssertUnwindSafe(f)) {
        // Dropping a discarded result or panic payload can itself panic.
        std::mem::forget(panic);
    }
}
