//! Receive a batch of messages into a user-space pool without waiting.

use std::{collections::VecDeque, io, mem::MaybeUninit, os::fd::AsRawFd};

use compio_buf::IoBufMut;
use rustix::net::{RecvFlags, ReturnFlags};
use smallvec::SmallVec;

use super::recv_msg::{NAME_LEN, RecvMsgMultiResult, finish_raw, regions};
use crate::{AsFd, BufferPool, BufferRef};

const BATCH: usize = 32;

/// Receive up to `max` messages, at most 32, from a socket into buffers of a
/// user-space pool without waiting, and append them to `out`.
///
/// Returns how many messages it tried to receive: fewer appended means the
/// socket has no more. Every message takes one buffer, laid out as by
/// [`RecvMsgMulti`](crate::op::RecvMsgMulti). Returns [`WouldBlock`] if no
/// message is ready, an error from [`BufferPool::pop`] if no buffer is
/// available, and [`Unsupported`] for a pool whose buffers are in an io-uring
/// buffer ring.
///
/// [`WouldBlock`]: io::ErrorKind::WouldBlock
/// [`Unsupported`]: io::ErrorKind::Unsupported
pub fn recv_msg_batch(
    fd: impl AsFd,
    pool: &BufferPool,
    control_len: usize,
    flags: RecvFlags,
    max: usize,
    out: &mut VecDeque<RecvMsgMultiResult>,
) -> io::Result<usize> {
    let max = max.clamp(1, BATCH);
    let mut bufs = SmallVec::<[BufferRef; BATCH]>::new();
    while bufs.len() < max {
        match pool.pop() {
            Ok(buffer) => bufs.push(buffer),
            Err(e) if bufs.is_empty() => return Err(e),
            Err(_) => break,
        }
    }
    let tried = bufs.len();

    let mut iovs = [const { MaybeUninit::<libc::iovec>::uninit() }; BATCH];
    let mut msgs = [const { MaybeUninit::<libc::msghdr>::uninit() }; BATCH];
    for (i, buffer) in bufs.iter_mut().enumerate() {
        let (mut payload, mut control, name) = regions(buffer, control_len)?;
        // SAFETY: The regions stay in place while `bufs` holds the buffers.
        let (payload, control) = unsafe { (payload.as_uninit(), control.as_uninit()) };
        iovs[i].write(libc::iovec {
            iov_base: payload.as_mut_ptr().cast(),
            iov_len: payload.len(),
        });
        // SAFETY: `msghdr` is plain data; the fields used are all set below.
        let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
        msg.msg_name = name.cast();
        msg.msg_namelen = NAME_LEN as _;
        msg.msg_iov = iovs[i].as_mut_ptr();
        msg.msg_iovlen = 1;
        msg.msg_control = control.as_mut_ptr().cast();
        msg.msg_controllen = control.len() as _;
        msgs[i].write(msg);
    }
    // SAFETY: The first `bufs.len()` headers were written above.
    let msgs = unsafe { std::slice::from_raw_parts_mut(msgs.as_mut_ptr().cast(), bufs.len()) };
    let flags = (flags | RecvFlags::DONTWAIT).bits() as _;
    let fd = fd.as_fd().as_raw_fd();

    let (received, error) = recv(fd, msgs, flags)?;
    for (buffer, (msg, len)) in bufs.drain(..received.len()).zip(received) {
        // SAFETY: The kernel wrote the message into the regions of the buffer.
        out.push_back(unsafe {
            finish_raw(
                buffer,
                control_len,
                msg.msg_namelen as usize,
                msg.msg_controllen as _,
                len,
                // XNU echoes the `MSG_DONTWAIT` added above.
                ReturnFlags::from_bits_retain((msg.msg_flags & !libc::MSG_DONTWAIT) as _),
            )
        });
    }
    error.map_or(Ok(tried), Err)
}

type Received<'a> = (
    std::iter::Zip<std::slice::Iter<'a, libc::msghdr>, smallvec::IntoIter<[usize; BATCH]>>,
    Option<io::Error>,
);

/// Receive into `msgs`, returning the headers and payload lengths of the
/// messages received, at least one, and an error that followed them.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn recv(fd: i32, msgs: &mut [libc::msghdr], flags: libc::c_int) -> io::Result<Received<'_>> {
    let mut mmsgs = [const { MaybeUninit::<libc::mmsghdr>::uninit() }; BATCH];
    for (mmsg, msg) in mmsgs.iter_mut().zip(msgs.iter()) {
        mmsg.write(libc::mmsghdr {
            msg_hdr: *msg,
            msg_len: 0,
        });
    }
    // SAFETY: The first `msgs.len()` headers were written above.
    let mmsgs = unsafe {
        std::slice::from_raw_parts_mut(mmsgs.as_mut_ptr().cast::<libc::mmsghdr>(), msgs.len())
    };
    // SAFETY: Every header points to memory valid for the call.
    let n = unsafe {
        libc::recvmmsg(
            fd,
            mmsgs.as_mut_ptr(),
            mmsgs.len() as _,
            flags as _,
            std::ptr::null_mut(),
        )
    };
    if n < 0 {
        return Err(io::Error::last_os_error());
    }
    for (msg, mmsg) in msgs.iter_mut().zip(mmsgs.iter()) {
        *msg = mmsg.msg_hdr;
    }
    let lens = mmsgs.iter().map(|mmsg| mmsg.msg_len as usize).collect::<SmallVec<[usize; BATCH]>>();
    // An error after a message is reported by the next call.
    Ok((msgs[..n as usize].iter().zip(lens), None))
}

/// Receive into `msgs`, returning the headers and payload lengths of the
/// messages received, at least one, and an error that followed them.
#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn recv(fd: i32, msgs: &mut [libc::msghdr], flags: libc::c_int) -> io::Result<Received<'_>> {
    let mut lens = SmallVec::<[usize; BATCH]>::new();
    let mut error = None;
    for msg in msgs.iter_mut() {
        // SAFETY: The header points to memory valid for the call.
        let n = unsafe { libc::recvmsg(fd, msg, flags) };
        if n < 0 {
            let e = io::Error::last_os_error();
            if lens.is_empty() {
                return Err(e);
            }
            // The socket clears a pending error once reported, so keep it.
            if e.kind() != io::ErrorKind::WouldBlock {
                error = Some(e);
            }
            break;
        }
        lens.push(n as usize);
    }
    let n = lens.len();
    Ok((msgs[..n].iter().zip(lens), error))
}
