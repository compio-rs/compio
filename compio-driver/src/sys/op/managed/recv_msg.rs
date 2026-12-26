//! The buffer layout of messages received by `RecvMsgMulti`.
//!
//! Every message takes one buffer: a header, the source address, the
//! ancillary data, then the payload. This is the layout io-uring writes for
//! multishot recvmsg, and the user-space receivers write the same.

use std::{
    io,
    mem::{MaybeUninit, size_of},
    ptr::{self, NonNull},
    slice,
};

use compio_buf::{IntoInner, IoBuf, IoBufMut, SetLen};
use rustix::net::ReturnFlags;
use socket2::{SockAddr, SockAddrStorage};

use crate::BufferRef;

/// `io_uring_recvmsg_out`
#[repr(C)]
struct Header {
    namelen: u32,
    controllen: u32,
    payloadlen: u32,
    flags: u32,
}

const HEADER_LEN: usize = size_of::<Header>();
pub(crate) const NAME_LEN: usize = size_of::<SockAddrStorage>();

/// Result of [`RecvMsgMulti`](super::RecvMsgMulti).
pub struct RecvMsgMultiResult {
    buffer: BufferRef,
    clen: usize,
}

impl RecvMsgMultiResult {
    /// The buffer length a pool needs to receive messages with `control_len`
    /// bytes of ancillary data and up to `payload_len` bytes of payload.
    pub const fn buffer_len(control_len: usize, payload_len: usize) -> usize {
        HEADER_LEN + NAME_LEN + control_len + payload_len
    }

    /// Create [`RecvMsgMultiResult`] from a buffer received from
    /// [`RecvMsgMulti`](super::RecvMsgMulti).
    ///
    /// # Safety
    ///
    /// The buffer must be received from `RecvMsgMulti` or have the same
    /// format as the buffer received from `RecvMsgMulti`.
    pub unsafe fn new(buffer: BufferRef, clen: usize) -> Self {
        assert!(buffer.len() >= HEADER_LEN);
        let header = unsafe { buffer.as_ptr().cast::<Header>().read_unaligned() };
        assert!(buffer.len() >= Self::buffer_len(clen, header.payloadlen as usize));
        Self { buffer, clen }
    }

    fn header(&self) -> Header {
        // SAFETY: `new` checked the header is in the buffer.
        unsafe { self.buffer.as_ptr().cast::<Header>().read_unaligned() }
    }

    /// Get the payload data.
    pub fn data(&self) -> &[u8] {
        &self.buffer.as_init()[Self::buffer_len(self.clen, 0)..]
    }

    /// Get the source address if applicable.
    pub fn addr(&self) -> Option<SockAddr> {
        let namelen = (self.header().namelen as usize).min(NAME_LEN);
        if namelen == 0 {
            return None;
        }
        let mut addr = SockAddrStorage::zeroed();
        // SAFETY: The name region is in the buffer, and `addr` is as large.
        unsafe {
            ptr::copy_nonoverlapping(
                self.buffer.as_ptr().add(HEADER_LEN),
                (&raw mut addr).cast::<u8>(),
                namelen,
            );
            Some(SockAddr::new(addr, namelen as _))
        }
    }

    /// Get the ancillary data.
    pub fn ancillary(&self) -> &[u8] {
        let offset = HEADER_LEN + NAME_LEN;
        let len = (self.header().controllen as usize).min(self.clen);
        &self.buffer.as_init()[offset..offset + len]
    }

    /// Get flags returned by `recvmsg`.
    pub fn flags(&self) -> ReturnFlags {
        ReturnFlags::from_bits_retain(self.header().flags as _)
    }
}

impl IntoInner for RecvMsgMultiResult {
    type Inner = BufferRef;

    fn into_inner(self) -> Self::Inner {
        self.buffer
    }
}

/// A region of a pool buffer that a user-space receiver writes one part of a
/// message into.
#[doc(hidden)]
pub struct Region {
    ptr: NonNull<MaybeUninit<u8>>,
    cap: usize,
    len: usize,
}

impl IoBuf for Region {
    fn as_init(&self) -> &[u8] {
        // SAFETY: The first `len` bytes are written by the receiver.
        unsafe { slice::from_raw_parts(self.ptr.as_ptr().cast(), self.len) }
    }
}

impl SetLen for Region {
    unsafe fn set_len(&mut self, len: usize) {
        self.len = len.min(self.cap);
    }
}

impl IoBufMut for Region {
    unsafe fn as_uninit(&mut self) -> &mut [MaybeUninit<u8>] {
        // SAFETY: The region is within a buffer held by the operation.
        unsafe { slice::from_raw_parts_mut(self.ptr.as_ptr(), self.cap) }
    }
}

/// The payload and ancillary data regions of a pool buffer, for a message with
/// `clen` bytes of ancillary data, and where its source address goes, with room
/// for `NAME_LEN` bytes. They stay valid until the buffer is dropped.
pub(crate) fn regions(
    buffer: &mut BufferRef,
    clen: usize,
) -> io::Result<(Region, Region, *mut u8)> {
    // SAFETY: Only pointers into the buffer are kept.
    let bytes = unsafe { buffer.as_uninit() };
    let offset = RecvMsgMultiResult::buffer_len(clen, 0);
    let Some(payload_len) = bytes.len().checked_sub(offset) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "The buffer cannot hold the message header and ancillary data.",
        ));
    };
    let base = NonNull::new(bytes.as_mut_ptr()).expect("buffer pointer is not null");
    // SAFETY: All regions are within the buffer, and derive from one borrow.
    unsafe {
        Ok((
            Region {
                ptr: base.add(offset),
                cap: payload_len,
                len: 0,
            },
            Region {
                ptr: base.add(HEADER_LEN + NAME_LEN),
                cap: clen,
                len: 0,
            },
            base.add(HEADER_LEN).as_ptr().cast(),
        ))
    }
}

/// Where the source address of a message goes in a pool buffer, with room for
/// `NAME_LEN` bytes.
pub(crate) fn name_ptr(buffer: &mut BufferRef) -> *mut u8 {
    // SAFETY: Only the pointer is kept; `regions` checked the buffer is large
    // enough.
    unsafe { buffer.as_uninit().as_mut_ptr().cast::<u8>().add(HEADER_LEN) }
}

/// Write the source address of a message received into the [`regions`] of
/// `buffer`, its header, and wrap it.
///
/// # Safety
///
/// See [`finish_raw`].
pub(crate) unsafe fn finish(
    mut buffer: BufferRef,
    clen: usize,
    addr: Option<&SockAddr>,
    controllen: usize,
    payloadlen: usize,
    flags: ReturnFlags,
) -> RecvMsgMultiResult {
    let namelen = addr.map_or(0, |addr| (addr.len() as usize).min(NAME_LEN));
    if let Some(addr) = addr {
        // SAFETY: The name region holds `NAME_LEN` bytes.
        unsafe {
            ptr::copy_nonoverlapping(addr.as_ptr().cast::<u8>(), name_ptr(&mut buffer), namelen)
        };
    }
    unsafe { finish_raw(buffer, clen, namelen, controllen, payloadlen, flags) }
}

/// Write the header of a message received into the [`regions`] of `buffer`,
/// with its source address at [`name_ptr`], and wrap it.
///
/// # Safety
///
/// The regions of `buffer` must hold `namelen` bytes of address, `controllen`
/// bytes of ancillary data and `payloadlen` bytes of payload.
pub(crate) unsafe fn finish_raw(
    mut buffer: BufferRef,
    clen: usize,
    namelen: usize,
    controllen: usize,
    payloadlen: usize,
    flags: ReturnFlags,
) -> RecvMsgMultiResult {
    // `MSG_TRUNC` as an input flag reports the full datagram length.
    // SAFETY: Only the length is read.
    let capacity = unsafe { buffer.as_uninit() }.len();
    let payloadlen = payloadlen.min(capacity.saturating_sub(RecvMsgMultiResult::buffer_len(clen, 0)));
    let header = Header {
        namelen: namelen.min(NAME_LEN) as u32,
        controllen: controllen.min(clen) as u32,
        payloadlen: payloadlen as u32,
        flags: flags.bits(),
    };
    // SAFETY: The buffer holds at least the header, see `regions`.
    unsafe {
        buffer
            .as_uninit()
            .as_mut_ptr()
            .cast::<Header>()
            .write_unaligned(header);
        buffer.set_len(RecvMsgMultiResult::buffer_len(clen, payloadlen));
        RecvMsgMultiResult::new(buffer, clen)
    }
}
