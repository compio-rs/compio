/// A label for a set of tasks, inherited by the tasks they spawn.
///
/// A group is a label, not a scope: nothing waits for the tasks of a group,
/// and a group does not end when the task that started it does.
/// [`Executor::cancel_group`] drops the futures of the group's tasks at once;
/// it does not join them and does not ask them to stop cooperatively. It does
/// not stop `spawn_blocking` work that is already running.
///
/// A task spawned while another task is being polled joins that task's group,
/// so a whole tree of tasks shares one group. [`Executor::with_group`] sets the
/// group of the tasks spawned inside it. Groups have no effect on how tasks
/// run. The value is chosen by the caller; the executor only compares groups
/// for equality.
///
/// **Unstable**: only available with `RUSTFLAGS="--cfg compio_sim"`, and may
/// change in any release.
///
/// [`Executor::with_group`]: crate::Executor::with_group
/// [`Executor::cancel_group`]: crate::Executor::cancel_group
#[cfg_attr(docsrs, doc(cfg(compio_sim)))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TaskGroup(pub u64);

impl TaskGroup {
    /// The group of tasks spawned outside any grouped task or
    /// [`with_group`](crate::Executor::with_group) scope.
    pub const NONE: Self = Self(0);
}
