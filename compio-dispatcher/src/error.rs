use std::fmt;

/// A task that [`Dispatcher::dispatch`](crate::Dispatcher::dispatch) could not
/// send because all dispatcher threads have exited.
#[derive(Copy, Clone, PartialEq, Eq)]
pub struct DispatchError<T>(pub T);

impl<T> DispatchError<T> {
    /// Recover the original closure.
    pub fn into_inner(self) -> T {
        self.0
    }
}

impl<T> fmt::Debug for DispatchError<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        "DispatchError(..)".fmt(f)
    }
}

impl<T> fmt::Display for DispatchError<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("all dispatcher threads have exited")
    }
}

impl<T> std::error::Error for DispatchError<T> {}
