//! Which ready task is polled next, only with `--cfg compio_sim`.

use std::{cell::RefCell, iter::successors};

use slotmap::{Key, KeyData};

use crate::{
    Executor,
    queue::{Inner, TaskId, TaskQueue},
};

/// Identifies a task within its executor.
///
/// A key is not reused while the executor lives. The same program polled in
/// the same order gets the same keys.
///
/// **Unstable**: only available with `RUSTFLAGS="--cfg compio_sim"`.
#[cfg_attr(docsrs, doc(cfg(compio_sim)))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TaskKey(u64);

impl TaskKey {
    /// The key as an integer, for logging.
    pub fn as_u64(self) -> u64 {
        self.0
    }
}

/// Chooses which ready task is polled next.
///
/// **Unstable**: only available with `RUSTFLAGS="--cfg compio_sim"`.
#[cfg_attr(docsrs, doc(cfg(compio_sim)))]
pub trait Picker: 'static {
    /// Returns one of the `ready` tasks.
    ///
    /// They are in the order the executor would poll them, so returning the
    /// first one changes nothing. There is always at least one. The executor
    /// panics if the returned task is not ready.
    fn pick(&mut self, ready: &[TaskKey]) -> TaskKey;
}

impl Executor {
    /// Let `picker` choose the order in which ready tasks are polled.
    ///
    /// A task can call this too. It then applies from the next poll on.
    ///
    /// **Unstable**: only available with `RUSTFLAGS="--cfg compio_sim"`.
    ///
    /// # Panics
    ///
    /// Panics if it is called from [`Picker::pick`].
    #[cfg_attr(docsrs, doc(cfg(compio_sim)))]
    pub fn set_picker(&self, picker: impl Picker) {
        // Dropped after the borrow ends.
        let _old = self
            .queue()
            .picker
            .0
            .try_borrow_mut()
            .expect("set_picker was called from Picker::pick")
            .replace(Box::new(picker));
    }

    /// Returns whether a task of this executor is being polled.
    ///
    /// **Unstable**: only available with `RUSTFLAGS="--cfg compio_sim"`.
    #[cfg_attr(docsrs, doc(cfg(compio_sim)))]
    pub fn is_polling(&self) -> bool {
        // A task is out of its slot while it is polled.
        unsafe {
            self.queue()
                .with_inner(|inner| inner.map.values().any(|item| item.task.is_none()))
        }
    }
}

#[derive(Default)]
pub(crate) struct PickerSlot(RefCell<Option<Box<dyn Picker>>>);

impl PickerSlot {
    /// Move the task that the picker picks to the front of the ready list.
    pub(crate) fn pick(&self, queue: &TaskQueue) {
        let mut picker = self.0.borrow_mut();
        let Some(picker) = &mut *picker else {
            return;
        };
        let ready = unsafe { queue.with_inner(|inner| inner.ready()) };
        if ready.is_empty() {
            return;
        }
        // The queue is not borrowed here, in case `pick` wakes a task.
        let key = KeyData::from_ffi(picker.pick(&ready).0).into();
        unsafe { queue.with_inner(|inner| inner.move_to_front(key)) }
    }
}

impl Inner {
    fn ready(&self) -> Vec<TaskKey> {
        successors(self.head, |&key| self.map[key].next)
            .map(|key| TaskKey(key.data().as_ffi()))
            .collect()
    }

    fn move_to_front(&mut self, key: TaskId) {
        let Some(item) = self.map.get(key).filter(|item| item.is_hot) else {
            panic!("Picker::pick returned a task that is not ready");
        };
        // The first task has nobody before it, and stays where it is.
        let Some(prev) = item.prev else { return };
        let next = item.next;
        self.map[prev].next = next;
        match next {
            Some(next) => self.map[next].prev = Some(prev),
            None => self.tail = Some(prev),
        }

        let old = self.head.replace(key).expect("the list is not empty");
        self.map[old].prev = Some(key);
        let item = &mut self.map[key];
        item.prev = None;
        item.next = Some(old);
    }
}
