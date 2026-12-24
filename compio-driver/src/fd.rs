#[cfg(unix)]
use std::os::fd::FromRawFd;
#[cfg(windows)]
use std::os::windows::io::{FromRawHandle, FromRawSocket, RawHandle, RawSocket};
use std::{
    future::poll_fn,
    mem::ManuallyDrop,
    ops::Deref,
    panic::RefUnwindSafe,
    task::{Context, Poll},
};

use crate::{AsFd, AsRawFd, BorrowedFd, RawFd};

cfg_select! {
    feature = "sync" => {
        use synchrony::sync;
    }
    _ => {
        use synchrony::unsync as sync;
    }
}

use sync::{mutex_blocking::Mutex, shared::Shared, waker_slot::WakerSlot};

#[derive(Debug)]
struct Inner<T> {
    fd: T,
    // The waiting `take`, which the last holder hands the fd to.
    taker: Mutex<Option<Shared<Handoff<T>>>>,
}

impl<T> Inner<T> {
    /// Registers `handoff` unless another `take` is still waiting.
    fn register(&self, handoff: &Shared<Handoff<T>>) -> bool {
        let mut taker = self.taker.lock();
        // A waiting `take` holds the other reference to its handoff.
        if taker
            .as_ref()
            .is_some_and(|taker| Shared::strong_count(taker) > 1)
        {
            return false;
        }
        *taker = Some(handoff.clone());
        true
    }
}

impl<T> RefUnwindSafe for Inner<T> {}

#[derive(Debug)]
struct Handoff<T> {
    fd: Mutex<Option<T>>,
    waker: WakerSlot,
}

impl<T> Handoff<T> {
    fn new() -> Self {
        Self {
            fd: Mutex::new(None),
            waker: WakerSlot::new(),
        }
    }

    fn send(&self, fd: T) {
        *self.fd.lock() = Some(fd);
        self.waker.wake();
    }

    fn poll_recv(&self, cx: &mut Context<'_>) -> Poll<T> {
        if let Some(fd) = self.fd.lock().take() {
            return Poll::Ready(fd);
        }
        self.waker.register(cx.waker());
        self.fd.lock().take().map_or(Poll::Pending, Poll::Ready)
    }
}

/// A shared fd. It is passed to the operations to make sure the fd won't be
/// closed before the operations complete.
#[derive(Debug)]
pub struct SharedFd<T>(ManuallyDrop<Shared<Inner<T>>>);

impl<T: AsFd> SharedFd<T> {
    /// Create the shared fd from an owned fd.
    pub fn new(fd: T) -> Self {
        unsafe { Self::new_unchecked(fd) }
    }
}

impl<T> SharedFd<T> {
    /// Create the shared fd.
    ///
    /// # Safety
    /// * T should own the fd.
    pub unsafe fn new_unchecked(fd: T) -> Self {
        Self(ManuallyDrop::new(Shared::new(Inner {
            fd,
            taker: Mutex::new(None),
        })))
    }

    fn into_shared(self) -> Shared<Inner<T>> {
        let mut this = ManuallyDrop::new(self);
        // SAFETY: `this` is never dropped, so the field is taken only once.
        unsafe { ManuallyDrop::take(&mut this.0) }
    }

    /// Try to take the inner owned fd.
    pub fn try_unwrap(self) -> Result<T, Self> {
        Shared::try_unwrap(self.into_shared())
            .map(|inner| inner.fd)
            .map_err(|shared| Self(ManuallyDrop::new(shared)))
    }

    /// Wait and take the inner owned fd. Returns `None` if another `take` is
    /// already waiting.
    pub async fn take(self) -> Option<T> {
        let handoff = Shared::new(Handoff::new());
        if !self.0.register(&handoff) {
            return None;
        }
        if let Some(inner) = Shared::into_inner(self.into_shared()) {
            return Some(inner.fd);
        }
        Some(poll_fn(|cx| handoff.poll_recv(cx)).await)
    }
}

impl<T> Drop for SharedFd<T> {
    fn drop(&mut self) {
        // SAFETY: the field is not used after this.
        let shared = unsafe { ManuallyDrop::take(&mut self.0) };
        if let Some(inner) = Shared::into_inner(shared) {
            let taker = inner.taker.lock().take();
            if let Some(handoff) = taker {
                // If the `take` was cancelled, the fd is dropped with the
                // handoff.
                handoff.send(inner.fd);
            }
        }
    }
}

impl<T: AsFd> AsFd for SharedFd<T> {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.fd.as_fd()
    }
}

impl<T: AsFd> AsRawFd for SharedFd<T> {
    fn as_raw_fd(&self) -> RawFd {
        self.as_fd().as_raw_fd()
    }
}

#[cfg(windows)]
impl<T: FromRawHandle> FromRawHandle for SharedFd<T> {
    unsafe fn from_raw_handle(handle: RawHandle) -> Self {
        unsafe { Self::new_unchecked(T::from_raw_handle(handle)) }
    }
}

#[cfg(windows)]
impl<T: FromRawSocket> FromRawSocket for SharedFd<T> {
    unsafe fn from_raw_socket(sock: RawSocket) -> Self {
        unsafe { Self::new_unchecked(T::from_raw_socket(sock)) }
    }
}

#[cfg(unix)]
impl<T: FromRawFd> FromRawFd for SharedFd<T> {
    unsafe fn from_raw_fd(fd: RawFd) -> Self {
        unsafe { Self::new_unchecked(T::from_raw_fd(fd)) }
    }
}

impl<T> Clone for SharedFd<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<T> Deref for SharedFd<T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        &self.0.fd
    }
}

/// Get a clone of [`SharedFd`].
pub trait ToSharedFd<T> {
    /// Return a cloned [`SharedFd`].
    fn to_shared_fd(&self) -> SharedFd<T>;
}

impl<T> ToSharedFd<T> for SharedFd<T> {
    fn to_shared_fd(&self) -> SharedFd<T> {
        self.clone()
    }
}
