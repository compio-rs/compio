#[cfg(feature = "once_cell_try")]
use std::sync::OnceLock;
use std::{io, os::fd::AsRawFd, sync::LazyLock};

use io_uring::{
    squeue::{Entry, Entry128, Flags},
    types::Fd,
};
use linux_raw_sys::io_uring::{
    IORING_ACCEPT_MULTISHOT, IORING_ACCEPT_POLL_FIRST, IORING_RECV_MULTISHOT,
    IORING_RECVSEND_POLL_FIRST, io_uring_sqe,
};
#[cfg(not(feature = "once_cell_try"))]
use once_cell::sync::OnceCell as OnceLock;
use rustix::net::{AddressFamily, SendFlags, SocketAddrUnix, SocketFlags, SocketType};

pub struct OpDesc {
    code: u8,
    ioprio: u16,
    len: u32,
}

impl From<u8> for OpDesc {
    fn from(value: u8) -> Self {
        Self {
            code: value,
            ioprio: 0,
            len: 0,
        }
    }
}

impl From<(u8, u16)> for OpDesc {
    fn from(value: (u8, u16)) -> Self {
        Self {
            code: value.0,
            ioprio: value.1,
            len: 0,
        }
    }
}

impl From<&Entry> for OpDesc {
    fn from(value: &Entry) -> Self {
        let sqe = value as *const Entry as *const io_uring_sqe;
        unsafe {
            Self {
                code: (*sqe).opcode,
                ioprio: (*sqe).ioprio,
                len: (*sqe).len,
            }
        }
    }
}

impl From<&Entry128> for OpDesc {
    fn from(value: &Entry128) -> Self {
        let sqe = value as *const Entry128 as *const io_uring_sqe;
        unsafe {
            Self {
                code: (*sqe).opcode,
                ioprio: (*sqe).ioprio,
                len: (*sqe).len,
            }
        }
    }
}

pub fn is_op_supported(desc: impl Into<OpDesc>) -> bool {
    let desc = desc.into();

    static PROBE: OnceLock<io_uring::Probe> = OnceLock::new();

    let op_supported = PROBE
        .get_or_try_init(|| {
            let mut probe = io_uring::Probe::new();

            io_uring::IoUring::new(2)?
                .submitter()
                .register_probe(&mut probe)?;

            std::io::Result::Ok(probe)
        })
        .map(|probe| probe.is_supported(desc.code))
        .unwrap_or_default();
    match desc.code {
        io_uring::opcode::Accept::CODE => op_supported && is_accept_ioprio_supported(desc.ioprio),
        io_uring::opcode::Recv::CODE => {
            op_supported && is_recv_ioprio_supported(desc.ioprio, desc.len)
        }
        io_uring::opcode::RecvMsg::CODE => op_supported && is_recvmsg_ioprio_supported(desc.ioprio),
        _ => op_supported,
    }
}

/// Submit queued entries and wait for one completion.
fn wait_for_completion(ring: &mut io_uring::IoUring) -> io::Result<()> {
    loop {
        match ring.submitter().submit_and_wait(1) {
            Ok(_) => {
                if !ring.completion().is_empty() {
                    return Ok(());
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

fn is_accept_ioprio_supported(ioprio: u16) -> bool {
    fn is_supported(ioprio: u16) -> io::Result<bool> {
        const ACCEPT_USER_DATA: u64 = 1;
        const CANCEL_USER_DATA: u64 = 2;

        let server = rustix::net::socket_with(
            AddressFamily::UNIX,
            SocketType::STREAM,
            SocketFlags::CLOEXEC,
            None,
        )?;
        rustix::net::bind(&server, &SocketAddrUnix::new_unnamed())?;
        rustix::net::listen(&server, 1)?;
        let addr = rustix::net::getsockname(&server)?;

        let mut ring = io_uring::IoUring::new(2)?;
        let mut entry = io_uring::opcode::Accept::new(
            Fd(server.as_raw_fd()),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
        .flags(libc::SOCK_CLOEXEC)
        .build()
        .user_data(ACCEPT_USER_DATA);
        let sqe = &raw mut entry as *mut io_uring_sqe;
        unsafe {
            (*sqe).ioprio |= ioprio;
            ring.submission().push(&entry).map_err(io::Error::other)?;
        }

        let client = rustix::net::socket_with(
            AddressFamily::UNIX,
            SocketType::STREAM,
            SocketFlags::CLOEXEC,
            None,
        )?;
        rustix::net::connect(&client, &addr)?;
        wait_for_completion(&mut ring)?;

        let cqe = ring
            .completion()
            .next()
            .ok_or_else(|| io::Error::other("No completion event received"))?;
        let result = cqe.result();
        let more = io_uring::cqueue::more(cqe.flags());
        if result >= 0 {
            unsafe { libc::close(result) };
        }

        if more {
            // The multishot accept is still armed.
            let cancel = io_uring::opcode::AsyncCancel::new(ACCEPT_USER_DATA)
                .build()
                .user_data(CANCEL_USER_DATA);
            unsafe { ring.submission().push(&cancel) }.map_err(io::Error::other)?;
            let mut cancel_done = false;
            let mut accept_done = false;
            while !cancel_done || !accept_done {
                wait_for_completion(&mut ring)?;
                while let Some(cqe) = ring.completion().next() {
                    match cqe.user_data() {
                        CANCEL_USER_DATA => {
                            cancel_done = true;
                            if cqe.result() == -libc::ENOENT {
                                // The accept request was already gone.
                                accept_done = true;
                            } else if cqe.result() < 0 {
                                return Err(io::Error::from_raw_os_error(-cqe.result()));
                            }
                        }
                        ACCEPT_USER_DATA => {
                            let result = cqe.result();
                            if result >= 0 {
                                unsafe { libc::close(result) };
                            }
                            // A successful accept keeps the multishot request
                            // armed (`IORING_CQE_F_MORE`), so it may report
                            // further accepted fds until the terminal CQE.
                            if !io_uring::cqueue::more(cqe.flags()) {
                                accept_done = true;
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        Ok(result >= 0)
    }

    static PROBE: [(u16, LazyLock<bool>); 2] = [
        (
            IORING_ACCEPT_POLL_FIRST as u16,
            LazyLock::new(|| is_supported(IORING_ACCEPT_POLL_FIRST as u16).unwrap_or_default()),
        ),
        (
            IORING_ACCEPT_MULTISHOT as u16,
            LazyLock::new(|| is_supported(IORING_ACCEPT_MULTISHOT as u16).unwrap_or_default()),
        ),
    ];

    let mut res = true;
    for (single_ioprio, probe) in &PROBE {
        if (ioprio & single_ioprio) != 0 {
            res &= **probe;
        }
    }
    res
}

fn is_recv_ioprio_supported(ioprio: u16, len: u32) -> bool {
    fn is_supported(ioprio: u16, pool: bool, len: u32) -> io::Result<bool> {
        let (server, client) = rustix::net::socketpair(
            AddressFamily::UNIX,
            SocketType::STREAM,
            SocketFlags::CLOEXEC,
            None,
        )?;

        let mut ring = io_uring::IoUring::new(2)?;

        let mut buffer = [0u8; 1];
        let len = if pool { len } else { buffer.len() as _ };
        let mut entry =
            io_uring::opcode::Recv::new(Fd(server.as_raw_fd()), buffer.as_mut_ptr(), len).build();
        if pool {
            entry = entry.flags(Flags::BUFFER_SELECT);
        }
        let sqe = &raw mut entry as *mut io_uring_sqe;
        unsafe {
            (*sqe).ioprio |= ioprio;
            ring.submission().push(&entry).map_err(io::Error::other)?;
        }

        rustix::net::send(&client, &[1u8], SendFlags::empty())?;
        wait_for_completion(&mut ring)?;

        let cqe = ring
            .completion()
            .next()
            .ok_or_else(|| io::Error::other("No completion event received"))?;
        let res = cqe.result();
        Ok(res >= 0 || res == -libc::ENOBUFS)
    }

    static POLL_FIRST: LazyLock<bool> = LazyLock::new(|| {
        is_supported(IORING_RECVSEND_POLL_FIRST as u16, false, 1).unwrap_or_default()
    });
    // Multishot RECV exists since 6.0, but Linux 6.0 through 6.16 reject it
    // with a nonzero length. Probe it with a zero length, which buffer
    // selection treats as the whole provided buffer; the missing buffer ring
    // makes the kernel return `-ENOBUFS` after validating the flags.
    static MULTISHOT: LazyLock<bool> =
        LazyLock::new(|| is_supported(IORING_RECV_MULTISHOT as u16, true, 0).unwrap_or_default());
    // Multishot RECV with a per-invocation nonzero length cap is supported
    // since 6.17.
    static MULTISHOT_NONZERO_LEN: LazyLock<bool> =
        LazyLock::new(|| is_supported(IORING_RECV_MULTISHOT as u16, true, 1).unwrap_or_default());

    let mut res = true;
    if (ioprio & IORING_RECVSEND_POLL_FIRST as u16) != 0 {
        res &= *POLL_FIRST;
    }
    if (ioprio & IORING_RECV_MULTISHOT as u16) != 0 {
        res &= *MULTISHOT;
        if len != 0 {
            res &= *MULTISHOT_NONZERO_LEN;
        }
    }
    res
}

fn is_recvmsg_ioprio_supported(ioprio: u16) -> bool {
    fn is_supported(ioprio: u16, pool: bool) -> io::Result<bool> {
        let (server, client) = rustix::net::socketpair(
            AddressFamily::UNIX,
            SocketType::STREAM,
            SocketFlags::CLOEXEC,
            None,
        )?;

        let mut ring = io_uring::IoUring::new(2)?;

        let mut msghdr: libc::msghdr = unsafe { std::mem::zeroed() };
        msghdr.msg_namelen = std::mem::size_of::<libc::sockaddr_storage>() as _;
        msghdr.msg_controllen = 64;

        let mut entry = io_uring::opcode::RecvMsg::new(Fd(server.as_raw_fd()), &mut msghdr).build();
        if pool {
            entry = entry.flags(Flags::BUFFER_SELECT);
        }
        let sqe = &raw mut entry as *mut io_uring_sqe;
        unsafe {
            (*sqe).ioprio |= ioprio;
            ring.submission().push(&entry).map_err(io::Error::other)?;
        }

        rustix::net::send(&client, &[1u8], SendFlags::empty())?;
        wait_for_completion(&mut ring)?;

        let cqe = ring
            .completion()
            .next()
            .ok_or_else(|| io::Error::other("No completion event received"))?;
        let res = cqe.result();
        Ok(res >= 0 || res == -libc::ENOBUFS)
    }

    static PROBE: [(u16, LazyLock<bool>); 2] = [
        (
            IORING_RECVSEND_POLL_FIRST as u16,
            LazyLock::new(|| {
                is_supported(IORING_RECVSEND_POLL_FIRST as u16, false).unwrap_or_default()
            }),
        ),
        (
            IORING_RECV_MULTISHOT as u16,
            LazyLock::new(|| is_supported(IORING_RECV_MULTISHOT as u16, true).unwrap_or_default()),
        ),
    ];

    let mut res = true;
    for (single_ioprio, probe) in &PROBE {
        if (ioprio & single_ioprio) != 0 {
            res &= **probe;
        }
    }
    res
}

/// The kernel version of Linux.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct KernelVersion {
    pub major: u8,
    pub minor: u8,
}

impl From<(u8, u8)> for KernelVersion {
    fn from((major, minor): (u8, u8)) -> Self {
        Self { major, minor }
    }
}

/// Returns the kernel version of Linux, or `None` if it cannot be determined.
fn kernel_version() -> Option<KernelVersion> {
    static VERSION: OnceLock<Option<KernelVersion>> = OnceLock::new();

    *VERSION.get_or_init(|| {
        let info = rustix::system::uname();
        let version = info.release().to_str().ok()?;
        let mut parts = version.split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next()?.parse().ok()?;
        Some(KernelVersion { major, minor })
    })
}

pub fn is_kernel_at_least(v: impl Into<KernelVersion>) -> bool {
    kernel_version()
        .map(|kv| kv >= v.into())
        .unwrap_or_default()
}

pub(crate) fn set_poll_first(mut entry: Entry, flag: bool) -> Entry {
    if flag {
        let ioprio = match entry.get_opcode() as u8 {
            io_uring::opcode::Accept::CODE
                if is_accept_ioprio_supported(IORING_ACCEPT_POLL_FIRST as u16) =>
            {
                IORING_ACCEPT_POLL_FIRST
            }
            io_uring::opcode::Recv::CODE
                if is_recv_ioprio_supported(IORING_RECVSEND_POLL_FIRST as u16, 0) =>
            {
                IORING_RECVSEND_POLL_FIRST
            }
            io_uring::opcode::RecvMsg::CODE
                if is_recvmsg_ioprio_supported(IORING_RECVSEND_POLL_FIRST as u16) =>
            {
                IORING_RECVSEND_POLL_FIRST
            }
            _ => 0,
        };
        let sqe = &raw mut entry as *mut io_uring_sqe;
        unsafe {
            (*sqe).ioprio |= ioprio as u16;
        }
    }
    entry
}
