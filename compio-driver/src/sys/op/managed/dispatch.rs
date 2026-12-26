//! Managed operations that pick the io-uring operation for a pool in a buffer
//! ring, and the user-space one otherwise.

use compio_buf::*;
use rustix::net::{RecvFlags, ReturnFlags};
use socket2::SockAddr;

pub use super::recv_msg::RecvMsgMultiResult;
use super::{fallback, iour};
#[cfg(fusion)]
use crate::{OpType, PollOpCode};
use crate::{BufferPool, BufferRef, IourOpCode, OpEntry, sys::pal::*};

macro_rules! mop {
    (<$($ty:ident: $trait:ident),* $(,)?> $name:ident( $($arg:ident: $arg_t:ty),* $(,)? ) with $pool:ident) => {
        mop!(<$($ty: $trait),*> $name( $($arg: $arg_t),* ) with $pool; crate::BufferRef);
    };
    (<$($ty:ident: $trait:ident),* $(,)?> $name:ident( $($arg:ident: $arg_t:ty),* $(,)? ) with $pool:ident; $inner:ty) => {
        ::paste::paste!{
            enum [< $name Inner >] <$($ty: $trait),*> {
                User(fallback::$name<$($ty),*>),
                Ring(iour::$name<$($ty),*>),
            }

            #[doc = concat!("A fused `", stringify!($name), "` operation")]
            pub struct $name <$($ty: $trait),*> {
                inner: [< $name Inner >] <$($ty),*>
            }

            impl<$($ty: $trait),*> $name <$($ty),*> {
                #[doc = concat!("Create a new `", stringify!($name), "`.")]
                pub fn new($($arg: $arg_t),*) -> std::io::Result<Self> {
                    Ok(if $pool.is_io_uring()? {
                        Self {
                            inner: [< $name Inner >]::Ring(iour::$name::new($($arg),*)?),
                        }
                    } else {
                        Self {
                            inner: [< $name Inner >]::User(fallback::$name::new($($arg),*)?),
                        }
                    })
                }

                #[cfg(fusion)]
                fn user(&mut self) -> &mut fallback::$name<$($ty),*> {
                    match &mut self.inner {
                        [< $name Inner >]::User(op) => op,
                        [< $name Inner >]::Ring(_) => unreachable!("polling driver has no buffer ring"),
                    }
                }
            }

            impl <$($ty: $trait),*> crate::TakeBuffer for $name <$($ty),*> {
                type Buffer = $inner;

                fn take_buffer(self) -> Option<$inner> {
                    match self.inner {
                        [< $name Inner >]::Ring(op) => op.take_buffer().map(Into::into),
                        [< $name Inner >]::User(op) => op.take_buffer().map(Into::into),
                    }
                }
            }

            #[cfg(fusion)]
            unsafe impl<$($ty: $trait),*> PollOpCode for $name<$($ty),*> {
                type Control = <fallback::$name<$($ty),*> as PollOpCode>::Control;

                unsafe fn init(&mut self, ctrl: &mut Self::Control) {
                    unsafe { PollOpCode::init(self.user(), ctrl) }
                }

                fn pre_submit(&mut self, control: &mut Self::Control) -> std::io::Result<crate::Decision> {
                    PollOpCode::pre_submit(self.user(), control)
                }

                fn op_type(&mut self, control: &mut Self::Control) -> Option<OpType> {
                    PollOpCode::op_type(self.user(), control)
                }

                fn operate(
                    &mut self, control: &mut Self::Control,
                ) -> std::task::Poll<std::io::Result<usize>> {
                    PollOpCode::operate(self.user(), control)
                }

                unsafe fn set_result(&mut self, control: &mut Self::Control, result: &std::io::Result<usize>, extra: &crate::Extra) {
                    // SAFETY: The inner polling operation produced this completion.
                    unsafe { PollOpCode::set_result(self.user(), control, result, extra) }
                }
            }

            unsafe impl<$($ty: $trait),*> IourOpCode for $name<$($ty),*> {
                type Control = (
                    <iour::$name<$($ty),*> as IourOpCode>::Control,
                    <fallback::$name<$($ty),*> as IourOpCode>::Control,
                );

                unsafe fn init(&mut self, ctrl: &mut Self::Control) {
                    match &mut self.inner {
                        [< $name Inner >]::Ring(op) => unsafe { IourOpCode::init(op, &mut ctrl.0) },
                        [< $name Inner >]::User(op) => unsafe { IourOpCode::init(op, &mut ctrl.1) },
                    }
                }

                fn create_entry(&mut self, ctrl: &mut Self::Control) -> OpEntry {
                    match &mut self.inner {
                        [< $name Inner >]::Ring(op) => IourOpCode::create_entry(op, &mut ctrl.0),
                        [< $name Inner >]::User(op) => IourOpCode::create_entry(op, &mut ctrl.1),
                    }
                }

                fn create_entry_fallback(&mut self, ctrl: &mut Self::Control) -> OpEntry {
                    match &mut self.inner {
                        [< $name Inner >]::Ring(op) => IourOpCode::create_entry_fallback(op, &mut ctrl.0),
                        [< $name Inner >]::User(op) => IourOpCode::create_entry_fallback(op, &mut ctrl.1),
                    }
                }

                fn call_blocking(&mut self, ctrl: &mut Self::Control) -> std::io::Result<usize> {
                    match &mut self.inner {
                        [< $name Inner >]::Ring(op) => IourOpCode::call_blocking(op, &mut ctrl.0),
                        [< $name Inner >]::User(op) => IourOpCode::call_blocking(op, &mut ctrl.1),
                    }
                }

                unsafe fn set_result(&mut self, ctrl: &mut Self::Control, result: &std::io::Result<usize>, extra: &crate::Extra) {
                    match &mut self.inner {
                        [< $name Inner >]::Ring(op) => unsafe { IourOpCode::set_result(op, &mut ctrl.0, result, extra) },
                        [< $name Inner >]::User(op) => unsafe { IourOpCode::set_result(op, &mut ctrl.1, result, extra) },
                    }
                }

                unsafe fn push_multishot(&mut self, ctrl: &mut Self::Control, result: std::io::Result<usize>, extra: crate::Extra) {
                    match &mut self.inner {
                        [< $name Inner >]::Ring(op) => unsafe { IourOpCode::push_multishot(op, &mut ctrl.0, result, extra) },
                        [< $name Inner >]::User(op) => unsafe { IourOpCode::push_multishot(op, &mut ctrl.1, result, extra) },
                    }
                }

                fn pop_multishot(&mut self, ctrl: &mut Self::Control) -> Option<BufResult<usize, crate::Extra>> {
                    match &mut self.inner {
                        [< $name Inner >]::Ring(op) => IourOpCode::pop_multishot(op, &mut ctrl.0),
                        [< $name Inner >]::User(op) => IourOpCode::pop_multishot(op, &mut ctrl.1),
                    }
                }
            }
        }
    };
}

mop!(<S: AsFd> ReadManagedAt(fd: S, offset: u64, pool: &BufferPool, len: usize) with pool);
mop!(<S: AsFd> ReadManaged(fd: S, pool: &BufferPool, len: usize) with pool);
mop!(<S: AsSocketState> RecvManaged(fd: S, pool: &BufferPool, len: usize, flags: RecvFlags) with pool);
mop!(<S: AsSocketState> RecvFromManaged(fd: S, pool: &BufferPool, len: usize, flags: RecvFlags) with pool; (BufferRef, Option<SockAddr>));
mop!(<C: IoBufMut, S: AsSocketState> RecvMsgManaged(fd: S, pool: &BufferPool, len: usize, control: C, flags: RecvFlags) with pool; ((BufferRef, C), Option<SockAddr>, usize, ReturnFlags));
mop!(<S: AsFd> ReadMultiAt(fd: S, offset: u64, pool: &BufferPool, len: usize) with pool);
mop!(<S: AsFd> ReadMulti(fd: S, pool: &BufferPool, len: usize) with pool);
mop!(<S: AsSocketState> RecvMulti(fd: S, pool: &BufferPool, len: usize, flags: RecvFlags) with pool);
mop!(<S: AsSocketState> RecvFromMulti(fd: S, pool: &BufferPool, flags: RecvFlags) with pool; RecvFromMultiResult);
mop!(<S: AsSocketState> RecvMsgMulti(fd: S, pool: &BufferPool, control_len: usize, flags: RecvFlags) with pool; RecvMsgMultiResult);

enum RecvFromMultiResultInner {
    User(fallback::RecvFromMultiResult),
    Ring(iour::RecvFromMultiResult),
}

/// Result of [`RecvFromMulti`].
pub struct RecvFromMultiResult {
    inner: RecvFromMultiResultInner,
}

impl From<fallback::RecvFromMultiResult> for RecvFromMultiResult {
    fn from(result: fallback::RecvFromMultiResult) -> Self {
        Self {
            inner: RecvFromMultiResultInner::User(result),
        }
    }
}

impl From<iour::RecvFromMultiResult> for RecvFromMultiResult {
    fn from(result: iour::RecvFromMultiResult) -> Self {
        Self {
            inner: RecvFromMultiResultInner::Ring(result),
        }
    }
}

impl RecvFromMultiResult {
    /// Create [`RecvFromMultiResult`] from a buffer received from
    /// [`RecvFromMulti`] on a buffer ring.
    ///
    /// # Safety
    ///
    /// The buffer must be received from [`RecvFromMulti`] or have the same
    /// format as the buffer received from [`RecvFromMulti`].
    pub unsafe fn new(buffer: BufferRef) -> Self {
        Self {
            inner: RecvFromMultiResultInner::Ring(unsafe { iour::RecvFromMultiResult::new(buffer) }),
        }
    }

    /// Get the payload data.
    pub fn data(&self) -> &[u8] {
        match &self.inner {
            RecvFromMultiResultInner::User(result) => result.data(),
            RecvFromMultiResultInner::Ring(result) => result.data(),
        }
    }

    /// Get the source address if applicable.
    pub fn addr(&self) -> Option<SockAddr> {
        match &self.inner {
            RecvFromMultiResultInner::User(result) => result.addr(),
            RecvFromMultiResultInner::Ring(result) => result.addr(),
        }
    }
}

impl IntoInner for RecvFromMultiResult {
    type Inner = BufferRef;

    fn into_inner(self) -> Self::Inner {
        match self.inner {
            RecvFromMultiResultInner::User(result) => result.into_inner(),
            RecvFromMultiResultInner::Ring(result) => result.into_inner(),
        }
    }
}

