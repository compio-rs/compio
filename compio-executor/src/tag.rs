/// A label carried by a task and inherited by the tasks it spawns.
///
/// A task spawned while another task is being polled gets that task's tag, so
/// a whole tree of tasks shares one tag. [`Executor::with_tag`] sets the tag of
/// the tasks spawned inside it, and [`Executor::cancel_tagged`] drops every
/// task with a tag at once.
///
/// Tags have no effect on how tasks run. They name a group of tasks, for
/// example all tasks of one simulated process in a deterministic simulation.
///
/// [`Executor::with_tag`]: crate::Executor::with_tag
/// [`Executor::cancel_tagged`]: crate::Executor::cancel_tagged
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TaskTag(pub u64);

impl TaskTag {
    /// The tag of tasks spawned outside any tagged task or
    /// [`with_tag`](crate::Executor::with_tag) scope.
    pub const NONE: Self = Self(0);
}
