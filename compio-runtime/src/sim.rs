//! Control of a runtime by a simulator, only with `--cfg compio_sim`.
//!
//! **Unstable**: this module may change in any release.

pub use compio_executor::{Picker, TaskKey};

use crate::Runtime;

impl Runtime {
    /// Let `picker` choose the order in which ready tasks are polled.
    ///
    /// The future passed to [`block_on`](Self::block_on) is not a task, so the
    /// picker does not see it.
    #[cfg_attr(docsrs, doc(cfg(compio_sim)))]
    pub fn set_picker(&self, picker: impl Picker) {
        self.scheduler.executor.set_picker(picker);
    }

    /// Returns whether a task is ready, so that [`run`](Self::run) has work.
    #[cfg_attr(docsrs, doc(cfg(compio_sim)))]
    pub fn has_scheduled_tasks(&self) -> bool {
        self.scheduler.executor.has_task()
    }

    /// Drop all tasks, including those spawned while they are dropped.
    ///
    /// Their [`JoinHandle`](crate::JoinHandle)s return
    /// [`JoinError::Cancelled`](crate::JoinError::Cancelled). The runtime can be
    /// used again afterwards.
    ///
    /// # Panics
    ///
    /// Panics if a task of this runtime calls it, as a task cannot be dropped
    /// while it is polled. To stop the runtime of the calling task, wait until
    /// [`run`](Self::run) has returned.
    #[cfg_attr(docsrs, doc(cfg(compio_sim)))]
    pub fn clear(&self) {
        assert!(
            !self.scheduler.executor.is_polling(),
            "Runtime::clear was called by a task of the same runtime"
        );
        self.enter(|| self.scheduler.clear());
    }
}
