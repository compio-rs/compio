//! The scheduler and task-group parts of [`Executor`], compiled only with
//! `--cfg compio_sim`.

use std::cell::Cell;

use compio_log::trace;

use crate::{
    Executor, TaskGroup,
    queue::{TaskId, TaskQueue},
    task::Task,
};

#[derive(Debug)]
pub(crate) struct Hooks {
    /// Whether a scheduler, a group or `cancel_group` has been used. Until
    /// then the executor runs its plain FIFO poll loop. Never reset.
    pub on: Cell<bool>,
    pub current_group: Cell<TaskGroup>,
    /// Whether cancelled tasks are being dropped, so that tasks spawned by
    /// their destructors are cancelled as well.
    pub reaping: Cell<bool>,
    /// Whether `cancel_group` marked tasks that have not been dropped yet.
    pub doomed: Cell<bool>,
}

impl Hooks {
    pub fn new(has_scheduler: bool) -> Self {
        Self {
            on: Cell::new(has_scheduler),
            current_group: Cell::new(TaskGroup::NONE),
            reaping: Cell::new(false),
            doomed: Cell::new(false),
        }
    }
}

impl Executor {
    /// The poll loop once a scheduler, a group or `cancel_group` is in use.
    #[cold]
    pub(crate) fn run_hooked(&self, queue: &TaskQueue, limit: u32) -> u32 {
        // Each poll makes the group of the polled task current. Give the
        // caller its own group back afterwards.
        let outer = self.hooks.current_group.get();
        let polls = self.run_grouped(queue, limit);
        self.hooks.current_group.set(outer);
        polls
    }

    fn run_grouped(&self, queue: &TaskQueue, limit: u32) -> u32 {
        if self.hooks.doomed.get() {
            self.reap(queue);
        }
        for polls in 0..limit {
            let Some((id, task, group)) = queue.pop_grouped() else {
                return polls;
            };
            self.hooks.current_group.set(group);

            // SAFETY: Only the owning executor polls this task. Completed
            // tasks are removed from the queue before they can be run again.
            let res = unsafe { task.run() };
            self.finish(queue, id, task, res.is_ready());

            if self.hooks.doomed.get() {
                self.reap(queue);
            }
        }

        limit
    }

    /// Remove a task after its final poll, or put it back after another poll
    /// unless it was cancelled meanwhile.
    pub(crate) fn finish(&self, queue: &TaskQueue, id: TaskId, task: Task, ready: bool) {
        if ready {
            // SAFETY: The owning executor removes this task after its final
            // poll and never calls `Task::drop` on it again.
            unsafe { task.drop() };
            queue.remove(id);
        } else if let Some(task) = queue.reset_or_take(id, task) {
            // The task was cancelled while it was being polled.
            self.kill(task);
        }
    }

    /// Drop the tasks marked by [`cancel_group`](Self::cancel_group).
    #[cold]
    pub(crate) fn reap(&self, queue: &TaskQueue) {
        self.hooks.doomed.set(false);
        loop {
            let tasks = queue.take_doomed();
            if tasks.is_empty() {
                return;
            }
            for task in tasks {
                self.kill(task);
            }
        }
    }

    /// Drop the future of a task that was removed from the queue, and wake its
    /// `JoinHandle`.
    fn kill(&self, task: Task) {
        trace!(?task, "Killing task");
        let reaping = self.hooks.reaping.replace(true);
        // SAFETY: The task has been removed from the queue, so this is the
        // only time the executor finalizes it.
        unsafe { task.kill() };
        self.hooks.reaping.set(reaping);
    }

    /// Cancels every task in `group`, and returns how many there are.
    ///
    /// This includes tasks waiting to be woken, and the calling task itself
    /// if it is in the group. Their futures are not dropped right away but
    /// before the executor polls anything else: when the current poll
    /// returns, or at the start of the next [`tick`](Self::tick). Their
    /// [`JoinHandle`](crate::JoinHandle)s are woken then and return
    /// [`JoinError::Cancelled`](crate::JoinError::Cancelled). Tasks spawned
    /// by the destructors of these futures are cancelled as well. Tasks
    /// spawned afterwards are not affected, even in the same group.
    ///
    /// **Unstable**: only available with `RUSTFLAGS="--cfg compio_sim"`, and
    /// may change in any release.
    ///
    /// ```
    /// use compio_executor::{Executor, TaskGroup};
    ///
    /// let exe = Executor::new();
    /// let task = exe.with_group(TaskGroup(1), || exe.spawn(std::future::pending::<()>()));
    /// exe.tick();
    ///
    /// assert_eq!(exe.cancel_group(TaskGroup(1)), 1);
    /// exe.tick();
    /// assert!(task.is_finished());
    /// assert_eq!(exe.num_alive_tasks(), 0);
    /// ```
    #[cfg_attr(docsrs, doc(cfg(compio_sim)))]
    pub fn cancel_group(&self, group: TaskGroup) -> usize {
        self.hooks.on.set(true);
        let count = self.queue().doom_group(group);
        if count != 0 {
            self.hooks.doomed.set(true);
            if let Some(waker) = &self.shared().waker {
                // Get a driver that is waiting for I/O to tick again.
                waker.wake_by_ref();
            }
        }
        count
    }

    /// Returns the group that a task spawned now joins.
    ///
    /// This is the group of the task being polled, inside
    /// [`with_group`](Self::with_group) the group passed to it, and
    /// [`TaskGroup::NONE`] otherwise.
    ///
    /// **Unstable**: only available with `RUSTFLAGS="--cfg compio_sim"`, and
    /// may change in any release.
    #[cfg_attr(docsrs, doc(cfg(compio_sim)))]
    pub fn current_group(&self) -> TaskGroup {
        self.hooks.current_group.get()
    }

    /// Runs `f` with `group` as the [current group](Self::current_group), so
    /// that the tasks it spawns, and in turn the tasks those spawn, join
    /// `group`.
    ///
    /// **Unstable**: only available with `RUSTFLAGS="--cfg compio_sim"`, and
    /// may change in any release.
    ///
    /// ```
    /// use compio_executor::{Executor, TaskGroup};
    ///
    /// let exe = Executor::new();
    /// exe.with_group(TaskGroup(1), || {
    ///     assert_eq!(exe.current_group(), TaskGroup(1));
    ///     exe.spawn(async {}).detach();
    /// });
    /// assert_eq!(exe.current_group(), TaskGroup::NONE);
    /// ```
    #[cfg_attr(docsrs, doc(cfg(compio_sim)))]
    pub fn with_group<R>(&self, group: TaskGroup, f: impl FnOnce() -> R) -> R {
        struct Restore<'a>(&'a Cell<TaskGroup>, TaskGroup);

        impl Drop for Restore<'_> {
            fn drop(&mut self) {
                self.0.set(self.1);
            }
        }

        self.hooks.on.set(true);
        let current = &self.hooks.current_group;
        let _restore = Restore(current, current.replace(group));
        f()
    }
}
