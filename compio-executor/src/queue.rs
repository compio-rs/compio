use std::{fmt::Debug, ptr::NonNull};

use compio_send_wrapper::SendWrapper;
use slotmap::new_key_type;

use crate::{
    Runnable, Scheduler, Shared, TaskGroup, console::SpawnMeta, task::Task, util::assert_not_impl,
};

new_key_type! { pub struct TaskId; }

use compio_log::{instrument, trace};
use slotmap::SlotMap;

use crate::UnsafeCell;

/// Owns all live tasks. Only runnable tasks are linked into the FIFO, or
/// handed to the [`Scheduler`] if there is one.
pub struct TaskQueue {
    inner: UnsafeCell<Inner>,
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
                    .field("scheduler", &inner.scheduler.is_some())
                    .field("queued", &inner.queued)
                    .finish()
            })
        }
    }
}

struct Inner {
    map: SlotMap<TaskId, Item>,
    /// FIFO of runnable tasks, unused with a scheduler.
    head: Option<TaskId>,
    tail: Option<TaskId>,
    /// Decides the order of runnable tasks instead of the FIFO.
    scheduler: Option<Box<dyn Scheduler>>,
    /// Number of runnable tasks handed to the scheduler and not yet popped.
    queued: usize,
    /// Tasks marked by [`TaskQueue::doom_group`] and not yet dropped.
    doomed: Vec<TaskId>,
}

#[derive(Debug)]
struct Item {
    prev: Option<TaskId>,
    next: Option<TaskId>,
    task: Option<Task>,
    group: TaskGroup,
    is_hot: bool,
    /// To be dropped instead of polled again.
    doomed: bool,
}

impl TaskQueue {
    pub fn new(size: usize, scheduler: Option<Box<dyn Scheduler>>) -> Self {
        Self {
            inner: UnsafeCell::new(Inner::new(size, scheduler)),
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
                    inner.doomed.clear();
                    inner.queued = 0;
                    let Inner { map, scheduler, .. } = inner;
                    map.drain()
                        .filter_map(|(key, item)| {
                            if let Some(scheduler) = scheduler {
                                scheduler.remove(key.into());
                            }
                            item.task
                        })
                        .collect()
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
                if inner.scheduler.is_some() {
                    inner.queued != 0
                } else {
                    inner.head.is_some()
                }
            })
        }
    }

    /// Number of tasks, including those waiting to be woken.
    pub fn len(&self) -> usize {
        unsafe { self.with_inner(|inner| inner.map.len()) }
    }

    /// Unlink before polling so the task can immediately wake itself again.
    pub fn pop_hot(&self) -> Option<(TaskId, Task, TaskGroup)> {
        unsafe {
            self.with_inner(|inner| {
                if inner.scheduler.is_some() {
                    return inner.pop_scheduled();
                }
                let key = inner.head?;
                let item = &mut inner.map[key];
                debug_assert!(item.is_hot && item.prev.is_none());
                let task = item.task.take().expect("Task has already been taken");
                let group = item.group;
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

    /// Put a task back after a poll that did not complete it.
    ///
    /// Returns the task instead if it was doomed meanwhile; it is then removed
    /// and must be killed by the caller.
    pub fn reset(&self, key: TaskId, task: Task) -> Option<Task> {
        unsafe {
            self.with_inner(|inner| {
                let place = inner.map.get_mut(key).expect("Invalid key");
                debug_assert!(place.task.is_none(), "Task was not taken");
                if place.doomed {
                    inner.remove_doomed(key);
                    return Some(task);
                }
                place.task = Some(task);
                None
            })
        }
    }

    pub fn insert<F: Future + 'static>(
        &self,
        shared: NonNull<Shared>,
        tracker: SendWrapper<()>,
        future: F,
        meta: SpawnMeta,
        group: TaskGroup,
        doomed: bool,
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
                        group,
                        is_hot: false,
                        doomed,
                    }
                });
                if doomed {
                    inner.doomed.push(key);
                } else {
                    inner.make_hot(key);
                }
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
                        inner.doomed.push(key);
                        count += 1;
                    }
                }
                count
            })
        }
    }

    /// Remove the doomed tasks that are not being polled and return them, in
    /// the order they were marked.
    ///
    /// A doomed task that is being polled stays; [`reset`] returns it instead
    /// once its poll is over.
    ///
    /// [`reset`]: Self::reset
    pub fn take_doomed(&self) -> Vec<Task> {
        unsafe {
            self.with_inner(|inner| {
                let doomed = std::mem::take(&mut inner.doomed);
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

    /// # Safety
    ///
    /// The caller must ensure that no concurrent access to the queue occurs
    /// while this reference is active.
    #[inline(always)]
    unsafe fn with_inner<R, F: FnOnce(&mut Inner) -> R>(&self, f: F) -> R {
        // SAFETY: Caller must ensure no concurrent access to the queue.
        self.inner.with_mut(|inner| f(unsafe { &mut *inner }))
    }
}

impl Inner {
    fn new(size: usize, scheduler: Option<Box<dyn Scheduler>>) -> Self {
        Self {
            map: SlotMap::with_capacity_and_key(size),
            head: None,
            tail: None,
            scheduler,
            queued: 0,
            doomed: Vec::new(),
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
        if self.scheduler.is_some() {
            let group = item.group;
            self.schedule(key, group);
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

    #[cold]
    fn schedule(&mut self, key: TaskId, group: TaskGroup) {
        if let Some(scheduler) = &mut self.scheduler {
            self.queued += 1;
            scheduler.schedule(Runnable {
                key: key.into(),
                group,
            });
        }
    }

    #[cold]
    fn remove_doomed(&mut self, key: TaskId) {
        let item = self.map.remove(key).expect("Invalid key");
        self.detach(key, &item);
    }

    /// Ask the scheduler for the next runnable task, skipping tasks that have
    /// left the queue since they were scheduled.
    #[cold]
    fn pop_scheduled(&mut self) -> Option<(TaskId, Task, TaskGroup)> {
        let scheduler = self.scheduler.as_mut()?;
        while self.queued != 0 {
            let Some(key) = scheduler.next() else {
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
            self.queued -= 1;
            let task = item.task.take().expect("Task has already been taken");
            return Some((key, task, item.group));
        }
        None
    }

    /// Tell the scheduler that a task left.
    #[cold]
    fn detach_scheduled(&mut self, key: TaskId, is_hot: bool) {
        if let Some(scheduler) = &mut self.scheduler {
            if is_hot {
                self.queued -= 1;
            }
            scheduler.remove(key.into());
        }
    }

    /// Take an item that has been removed from the map off the ready list.
    #[inline]
    fn detach(&mut self, key: TaskId, item: &Item) {
        if self.scheduler.is_some() {
            self.detach_scheduled(key, item.is_hot);
            return;
        }

        if !item.is_hot {
            return;
        }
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
