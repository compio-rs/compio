use std::{any::Any, panic::AssertUnwindSafe, thread};

use compio_driver::{Callback, Oneshot, SpawnHandle};
use compio_runtime::{JoinHandle, Runtime, SpawnMeta};
use flume::Sender;
use futures_util::FutureExt;

use crate::{DispatchError, ignore_panic};

/// A closure to spawn, and the [`SpawnMeta`] of the `dispatch` call it came
/// from.
pub(crate) struct Spawning {
    task: Box<dyn Spawnable>,
    meta: SpawnMeta,
}

impl Spawning {
    pub(crate) fn send<F, R>(
        sender: &Sender<Self>,
        func: F,
        meta: SpawnMeta,
    ) -> Result<SpawnHandle<R>, DispatchError<F>>
    where
        F: AsyncFnOnce() -> R + Send + 'static,
        R: Send + 'static,
    {
        let (handle, callback) = Oneshot.prepare::<R>();
        DispatchTask { func, callback }.send(sender, meta)?;
        Ok(handle)
    }

    pub(crate) fn spawn(self) -> JoinHandle<()> {
        Runtime::with_current(|rt| self.task.spawn(rt, self.meta))
    }
}

trait Spawnable: Any + Send {
    fn spawn(self: Box<Self>, handle: &Runtime, meta: SpawnMeta) -> JoinHandle<()>;
}

struct DispatchTask<F, C> {
    func: F,
    callback: C,
}

impl<F, C> DispatchTask<F, C> {
    fn send(self, sender: &Sender<Spawning>, meta: SpawnMeta) -> Result<(), DispatchError<F>>
    where
        Self: Spawnable,
    {
        sender
            .send(Spawning {
                task: Box::new(self),
                meta,
            })
            .map_err(|err| {
                let task: Box<dyn Any> = err.0.task;
                let task = task
                    .downcast::<Self>()
                    .expect("failed send returns the submitted task");
                DispatchError(task.func)
            })
    }
}

impl<F, C, R> Spawnable for DispatchTask<F, C>
where
    F: AsyncFnOnce() -> R + Send + 'static,
    C: FnOnce(thread::Result<R>) + Send + 'static,
    R: Send + 'static,
{
    fn spawn(self: Box<Self>, handle: &Runtime, meta: SpawnMeta) -> JoinHandle<()> {
        let Self { func, callback } = *self;
        handle.spawn_at(
            async move {
                // The factory can panic before returning its future.
                let result = AssertUnwindSafe(async move { func().await })
                    .catch_unwind()
                    .await;
                ignore_panic(|| callback(result));
            },
            meta,
        )
    }
}
