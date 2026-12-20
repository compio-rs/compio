use std::{fmt::Debug, ptr::NonNull};

use compio_send_wrapper::SendWrapper;
use slotmap::new_key_type;

#[cfg(compio_sim)]
pub(crate) use self::hooks::Hooks;
use crate::{Shared, console::SpawnMeta, task::Task, util::assert_not_impl};

new_key_type! { pub struct TaskId; }

use compio_log::{instrument, trace};
use slotmap::SlotMap;

use crate::UnsafeCell;

/// Owns all live tasks. Only runnable tasks are linked into the FIFO.
pub struct TaskQueue {
    inner: UnsafeCell<Inner>,
    /// Set while a [`Scheduler`](crate::Scheduler) method runs, to catch
    /// calls back into the queue.
    #[cfg(compio_sim)]
    busy: std::rc::Rc<std::cell::Cell<bool>>,
}

assert_not_impl!(TaskQueue, Send);
assert_not_impl!(TaskQueue, Sync);

impl Debug for TaskQueue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        unsafe {
            self.with_inner(|inner| {
                f.debug_struct("TaskQueue")
                    .field("map", &inner.map)
                    .field("head", &inner.head)
                    .field("tail", &inner.tail)
                    .finish()
            })
        }
    }
}

#[derive(Debug)]
struct Inner {
    map: SlotMap<TaskId, Item>,
    head: Option<TaskId>,
    tail: Option<TaskId>,
    #[cfg(compio_sim)]
    hooks: Hooks,
}

#[derive(Debug)]
struct Item {
    prev: Option<TaskId>,
    next: Option<TaskId>,
    task: Option<Task>,
    is_hot: bool,
    #[cfg(compio_sim)]
    group: crate::TaskGroup,
    /// To be dropped instead of polled again.
    #[cfg(compio_sim)]
    doomed: bool,
}

impl TaskQueue {
    pub fn new(size: usize) -> Self {
        Self {
            inner: UnsafeCell::new(Inner::new(size)),
            #[cfg(compio_sim)]
            busy: Default::default(),
        }
    }

    /// Clear the map.
    ///
    /// # Safety
    ///
    /// Must only be called by `Executor`.
    pub unsafe fn clear(&self) {
        instrument!(compio_log::Level::DEBUG, "TaskQueue::clear");

        trace!("Clearing");

        loop {
            let tasks: Vec<Task> = unsafe {
                self.with_inner(|inner| {
                    inner.head = None;
                    inner.tail = None;
                    #[cfg(compio_sim)]
                    inner.hooks.forget_all(inner.map.keys());
                    inner.map.drain().filter_map(|(_, i)| i.task).collect()
                })
            };

            if tasks.is_empty() {
                trace!("Map empty, return");
                return;
            }

            for task in tasks {
                trace!(?task, "Dropping task");

                unsafe { task.drop() };
                task.wait_for_scheduling();
            }
        }
    }

    pub fn has_hot(&self) -> bool {
        unsafe {
            self.with_inner(|inner| {
                #[cfg(compio_sim)]
                if inner.hooks.has_scheduler() {
                    return inner.hooks.has_queued();
                }
                inner.head.is_some()
            })
        }
    }

    /// Number of tasks, including those waiting to be woken.
    pub fn len(&self) -> usize {
        unsafe { self.with_inner(|inner| inner.map.len()) }
    }

    /// Unlink before polling so the task can immediately wake itself again.
    pub fn pop_hot(&self) -> Option<(TaskId, Task)> {
        unsafe {
            self.with_inner(|inner| {
                #[cfg(compio_sim)]
                debug_assert!(!inner.hooks.has_scheduler());
                let key = inner.head?;
                let item = &mut inner.map[key];
                debug_assert!(item.is_hot && item.prev.is_none());
                let task = item.task.take().expect("Task has already been taken");
                item.is_hot = false;
                inner.head = item.next.take();
                if let Some(next) = inner.head {
                    inner.map[next].prev = None;
                } else {
                    inner.tail = None;
                }
                Some((key, task))
            })
        }
    }

    pub fn reset(&self, key: TaskId, task: Task) {
        unsafe {
            self.with_inner(|inner| {
                let place = inner.map.get_mut(key).expect("Invalid key");
                debug_assert!(place.task.is_none(), "Task was not taken");
                #[cfg(compio_sim)]
                debug_assert!(!place.doomed);
                place.task = Some(task);
            })
        }
    }

    pub fn insert<F: Future + 'static>(
        &self,
        shared: NonNull<Shared>,
        tracker: SendWrapper<()>,
        future: F,
        meta: SpawnMeta,
        #[cfg(compio_sim)] group: crate::TaskGroup,
        #[cfg(compio_sim)] doomed: bool,
    ) -> Task {
        unsafe {
            self.with_inner(|inner| {
                let mut ret = None;
                let key = inner.map.insert_with_key(|key| {
                    let [ptr, r] = Task::new::<F, 2>(key, shared, tracker, future, meta);
                    ret = Some(r);
                    Item {
                        prev: None,
                        next: None,
                        task: Some(ptr),
                        is_hot: false,
                        #[cfg(compio_sim)]
                        group,
                        #[cfg(compio_sim)]
                        doomed,
                    }
                });
                #[cfg(compio_sim)]
                if doomed {
                    inner.hooks.doom(key);
                    return ret.take().expect("Task was not initialized");
                }
                inner.make_hot(key);
                ret.take().expect("Task was not initialized")
            })
        }
    }

    pub fn make_hot(&self, key: TaskId) {
        unsafe { self.with_inner(|inner| inner.make_hot(key)) }
    }

    pub fn remove(&self, key: TaskId) {
        unsafe {
            self.with_inner(|inner| {
                let Some(item) = inner.map.remove(key) else {
                    return;
                };
                debug_assert!(item.task.is_none());

                // A task can wake itself even during its final poll.
                inner.detach(key, &item);
            })
        }
    }

    /// # Safety
    ///
    /// The caller must ensure that no concurrent access to the queue occurs
    /// while this reference is active.
    #[inline(always)]
    unsafe fn with_inner<R, F: FnOnce(&mut Inner) -> R>(&self, f: F) -> R {
        #[cfg(compio_sim)]
        debug_assert!(
            !self.busy.get(),
            "a Scheduler method called back into the executor"
        );
        // SAFETY: Caller must ensure no concurrent access to the queue.
        self.inner.with_mut(|inner| f(unsafe { &mut *inner }))
    }
}

impl Inner {
    fn new(size: usize) -> Self {
        Self {
            map: SlotMap::with_capacity_and_key(size),
            head: None,
            tail: None,
            #[cfg(compio_sim)]
            hooks: Hooks::default(),
        }
    }

    fn make_hot(&mut self, key: TaskId) {
        let Some(item) = self.map.get_mut(key) else {
            // A remote wake may arrive after the task has finished.
            return;
        };
        if item.is_hot {
            return;
        }

        item.is_hot = true;
        #[cfg(compio_sim)]
        if self.hooks.has_scheduler() {
            self.hooks.schedule(key);
            return;
        }
        item.prev = self.tail;
        if let Some(tail) = self.tail {
            self.map[tail].next = Some(key);
        } else {
            self.head = Some(key);
        }
        self.tail = Some(key);
    }

    /// Take an item that has been removed from the map off the ready list.
    #[inline(always)]
    fn detach(&mut self, key: TaskId, item: &Item) {
        #[cfg(not(compio_sim))]
        let _ = key;
        #[cfg(compio_sim)]
        if self.hooks.has_scheduler() {
            self.hooks.forget(key, item.is_hot);
            return;
        }
        if item.is_hot {
            if let Some(prev) = item.prev {
                self.map[prev].next = item.next;
            } else {
                self.head = item.next;
            }
            if let Some(next) = item.next {
                self.map[next].prev = item.prev;
            } else {
                self.tail = item.prev;
            }
        }
    }
}

/// The parts of the queue that only exist with `--cfg compio_sim`: the
/// scheduler and the cancellation of task groups.
#[cfg(compio_sim)]
mod hooks {
    use std::{cell::Cell, fmt, rc::Rc};

    use super::{Inner, TaskId, TaskQueue};
    use crate::{Scheduler, TaskGroup, task::Task};

    #[derive(Debug, Default)]
    pub(crate) struct Hooks {
        /// Decides the order of runnable tasks instead of the FIFO.
        scheduler: Option<Guarded>,
        /// Number of runnable tasks handed to the scheduler and not yet popped.
        queued: usize,
        /// Tasks marked by [`TaskQueue::doom_group`] and not yet dropped.
        doomed: Vec<TaskId>,
    }

    /// A scheduler that flags the queue as busy while one of its methods runs.
    struct Guarded {
        scheduler: Box<dyn Scheduler>,
        busy: Rc<Cell<bool>>,
    }

    impl fmt::Debug for Guarded {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("Scheduler").finish_non_exhaustive()
        }
    }

    impl Guarded {
        fn call<R>(&mut self, f: impl FnOnce(&mut dyn Scheduler) -> R) -> R {
            struct Reset<'a>(&'a Cell<bool>);

            impl Drop for Reset<'_> {
                fn drop(&mut self) {
                    self.0.set(false);
                }
            }

            if !cfg!(debug_assertions) {
                return f(&mut *self.scheduler);
            }
            self.busy.set(true);
            let _reset = Reset(&self.busy);
            f(&mut *self.scheduler)
        }
    }

    impl Hooks {
        #[inline(always)]
        pub fn has_scheduler(&self) -> bool {
            self.scheduler.is_some()
        }

        pub fn has_queued(&self) -> bool {
            self.queued != 0
        }

        pub fn doom(&mut self, key: TaskId) {
            self.doomed.push(key);
        }

        #[cold]
        pub fn schedule(&mut self, key: TaskId) {
            if let Some(scheduler) = &mut self.scheduler {
                self.queued += 1;
                scheduler.call(|s| s.schedule(key.into()));
            }
        }

        /// Tell the scheduler that a task left.
        #[cold]
        pub fn forget(&mut self, key: TaskId, is_hot: bool) {
            if let Some(scheduler) = &mut self.scheduler {
                if is_hot {
                    self.queued -= 1;
                }
                scheduler.call(|s| s.remove(key.into()));
            }
        }

        pub fn forget_all(&mut self, keys: impl Iterator<Item = TaskId>) {
            self.doomed.clear();
            self.queued = 0;
            if let Some(scheduler) = &mut self.scheduler {
                for key in keys {
                    scheduler.call(|s| s.remove(key.into()));
                }
            }
        }
    }

    impl TaskQueue {
        /// Hand runnable tasks to `scheduler` instead of the FIFO.
        pub fn set_scheduler(&mut self, scheduler: Box<dyn Scheduler>) {
            let busy = self.busy.clone();
            unsafe {
                self.with_inner(|inner| {
                    debug_assert!(inner.map.is_empty());
                    inner.hooks.scheduler = Some(Guarded { scheduler, busy });
                })
            }
        }

        /// [`pop_hot`](Self::pop_hot) with a scheduler, which also returns
        /// the group of the task.
        pub fn pop_grouped(&self) -> Option<(TaskId, Task, TaskGroup)> {
            unsafe {
                self.with_inner(|inner| {
                    if inner.hooks.has_scheduler() {
                        return inner.pop_scheduled();
                    }
                    let key = inner.head?;
                    let item = &mut inner.map[key];
                    let group = item.group;
                    debug_assert!(item.is_hot && item.prev.is_none());
                    let task = item.task.take().expect("Task has already been taken");
                    item.is_hot = false;
                    inner.head = item.next.take();
                    if let Some(next) = inner.head {
                        inner.map[next].prev = None;
                    } else {
                        inner.tail = None;
                    }
                    Some((key, task, group))
                })
            }
        }

        /// [`reset`](Self::reset) for a task that may have been cancelled
        /// while it was polled.
        ///
        /// Returns the task instead if it was doomed meanwhile; it is then
        /// removed and must be killed by the caller.
        pub fn reset_or_take(&self, key: TaskId, task: Task) -> Option<Task> {
            unsafe {
                self.with_inner(|inner| {
                    let place = inner.map.get_mut(key).expect("Invalid key");
                    debug_assert!(place.task.is_none(), "Task was not taken");
                    if place.doomed {
                        let item = inner.map.remove(key).expect("Invalid key");
                        inner.detach(key, &item);
                        return Some(task);
                    }
                    place.task = Some(task);
                    None
                })
            }
        }

        /// Mark every task in `group` to be dropped by [`take_doomed`], and
        /// return how many were newly marked.
        ///
        /// [`take_doomed`]: Self::take_doomed
        pub fn doom_group(&self, group: TaskGroup) -> usize {
            unsafe {
                self.with_inner(|inner| {
                    let mut count = 0;
                    for (key, item) in &mut inner.map {
                        if item.group == group && !item.doomed {
                            item.doomed = true;
                            inner.hooks.doomed.push(key);
                            count += 1;
                        }
                    }
                    count
                })
            }
        }

        /// Remove the doomed tasks that are not being polled and return them,
        /// in the order they were marked.
        ///
        /// A doomed task that is being polled stays; [`reset_or_take`] returns
        /// it instead once its poll is over.
        ///
        /// [`reset_or_take`]: Self::reset_or_take
        pub fn take_doomed(&self) -> Vec<Task> {
            unsafe {
                self.with_inner(|inner| {
                    let doomed = std::mem::take(&mut inner.hooks.doomed);
                    let mut tasks = Vec::with_capacity(doomed.len());
                    for key in doomed {
                        if inner.map.get(key).is_some_and(|item| item.task.is_some())
                            && let Some(item) = inner.map.remove(key)
                        {
                            inner.detach(key, &item);
                            tasks.extend(item.task);
                        }
                    }
                    tasks
                })
            }
        }
    }

    impl Inner {
        /// Ask the scheduler for the next runnable task, skipping tasks that
        /// have left the queue since they were scheduled.
        fn pop_scheduled(&mut self) -> Option<(TaskId, Task, TaskGroup)> {
            let scheduler = self.hooks.scheduler.as_mut()?;
            while self.hooks.queued != 0 {
                let Some(key) = scheduler.call(|s| s.next()) else {
                    debug_assert!(false, "Scheduler::next returned None with tasks queued");
                    return None;
                };
                let key = TaskId::from(key);
                let Some(item) = self.map.get_mut(key) else {
                    continue;
                };
                if !item.is_hot {
                    continue;
                }
                item.is_hot = false;
                self.hooks.queued -= 1;
                let task = item.task.take().expect("Task has already been taken");
                return Some((key, task, item.group));
            }
            None
        }
    }
}
