use std::{fmt::Debug, io};

use crate::{buffer_alloc::BufPtr, buffer_pool::Slot};

mod fallback;
#[cfg(io_uring)]
mod iour;

/// How the buffers of a pool reach operations: a buffer ring the kernel
/// selects from, or a queue operations pop from before submission.
#[doc(hidden)]
pub struct BufControl(Inner);

#[derive(Debug)]
enum Inner {
    #[cfg(io_uring)]
    Ring(iour::BufControl),
    Queue(fallback::BufControl),
}

impl Debug for BufControl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl BufControl {
    /// Register a buffer ring as group `bgid` where receives can use it, and
    /// fall back to a queue otherwise.
    ///
    /// # Safety
    ///
    /// The buffers must stay valid while the control exists, and must not be
    /// used until they are taken from the pool.
    pub(crate) unsafe fn new(
        driver: &mut super::Driver,
        bufs: &[Slot],
        buf_len: u32,
        bgid: u16,
    ) -> BufControl {
        #[cfg(io_uring)]
        if driver.as_iour().is_some() && supports_ring() {
            match unsafe { iour::BufControl::new(driver, bufs, buf_len, bgid) } {
                Ok(ring) => return Self(Inner::Ring(ring)),
                Err(e) => compio_log::warn!(
                    "Fail to register buffer ring: {e:?}, fallback to a user-space pool."
                ),
            }
        }
        _ = (driver, buf_len, bgid);
        Self(Inner::Queue(fallback::BufControl::new(bufs)))
    }

    /// Stop the kernel from selecting buffers.
    pub fn unregister(&mut self, driver: &mut crate::Driver) -> io::Result<()> {
        match &mut self.0 {
            #[cfg(io_uring)]
            Inner::Ring(ring) => ring.unregister(driver),
            Inner::Queue(_) => {
                _ = driver;
                Ok(())
            }
        }
    }

    pub fn pop(&mut self) -> io::Result<u16> {
        match &mut self.0 {
            #[cfg(io_uring)]
            Inner::Ring(ring) => ring.pop(),
            Inner::Queue(queue) => queue.pop(),
        }
    }

    /// # Safety
    ///
    /// The buffer must stay valid while the control exists.
    pub unsafe fn reset(&mut self, buffer_id: u16, ptr: BufPtr, len: u32) {
        match &mut self.0 {
            #[cfg(io_uring)]
            Inner::Ring(ring) => unsafe { ring.reset(buffer_id, ptr, len) },
            Inner::Queue(queue) => {
                _ = (ptr, len);
                queue.reset(buffer_id)
            }
        }
    }

    /// Get the buffer group id of the ring.
    #[cfg(io_uring)]
    pub fn buffer_group(&self) -> u16 {
        match &self.0 {
            Inner::Ring(ring) => ring.buffer_group(),
            Inner::Queue(_) => unreachable!("buffer group is only used by a buffer ring"),
        }
    }

    /// Test if the buffers are in a buffer ring.
    #[cfg(io_uring)]
    pub fn is_io_uring(&self) -> bool {
        matches!(self.0, Inner::Ring(_))
    }
}

/// Buffer rings are only used where recvmsg multishot is supported (Linux 6.0),
/// so that every receive of a ring-backed pool can select from the ring.
#[cfg(io_uring)]
fn supports_ring() -> bool {
    use io_uring::opcode::RecvMsgMulti;
    use linux_raw_sys::io_uring::IORING_RECV_MULTISHOT;

    crate::is_op_supported((RecvMsgMulti::CODE, IORING_RECV_MULTISHOT as u16))
}
