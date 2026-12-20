/// The group a task belongs to, inherited by the tasks it spawns.
///
/// A task spawned while another task is being polled joins that task's group,
/// so a whole tree of tasks shares one group. [`Executor::with_group`] sets the
/// group of the tasks spawned inside it, and [`Executor::cancel_group`] cancels
/// every task of a group at once.
///
/// Groups have no effect on how tasks run. The value is chosen by the caller;
/// the executor only compares groups for equality.
///
/// [`Executor::with_group`]: crate::Executor::with_group
/// [`Executor::cancel_group`]: crate::Executor::cancel_group
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TaskGroup(pub u64);

impl TaskGroup {
    /// The group of tasks spawned outside any grouped task or
    /// [`with_group`](crate::Executor::with_group) scope.
    pub const NONE: Self = Self(0);
}
