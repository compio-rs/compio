use std::{fmt, io, ptr, task::Poll};

pub use windows_sys::Win32::Networking::WinSock::CMSGHDR as CmsgHeader;
use windows_sys::{
    Win32::{
        Foundation::{
            ERROR_ADDRESS_ALREADY_ASSOCIATED, ERROR_ADDRESS_NOT_ASSOCIATED, ERROR_CONNECTION_ABORTED,
            ERROR_CONNECTION_ACTIVE, ERROR_CONNECTION_INVALID, ERROR_CONNECTION_REFUSED,
            ERROR_GRACEFUL_DISCONNECT, ERROR_HOST_DOWN, ERROR_HOST_UNREACHABLE,
            ERROR_NETWORK_UNREACHABLE, ERROR_PORT_UNREACHABLE, ERROR_PROTOCOL_UNREACHABLE,
            ERROR_BROKEN_PIPE, ERROR_HANDLE_EOF, ERROR_IO_INCOMPLETE, ERROR_IO_PENDING,
            ERROR_MORE_DATA, ERROR_NETNAME_DELETED, ERROR_NO_DATA, ERROR_NOT_FOUND,
            ERROR_PIPE_CONNECTED, ERROR_PIPE_NOT_CONNECTED, GetLastError,
        },
        Networking::WinSock::{
            SIO_GET_EXTENSION_FUNCTION_POINTER, WSAEADDRINUSE, WSAEADDRNOTAVAIL, WSAECONNABORTED,
            WSAECONNREFUSED, WSAEDISCON, WSAEHOSTDOWN, WSAEHOSTUNREACH, WSAEISCONN, WSAENETUNREACH,
            WSAENOTCONN, WSAECONNRESET, WSAGetLastError, WSAIoctl,
        },
        System::IO::{CancelIoEx, OVERLAPPED},
    },
    core::GUID,
};

use crate::syscall;

mod_use::mod_use![fd];

pub mod reexport {
    pub use super::Overlapped;
}

/// The overlapped struct we actually used for IOCP.
#[repr(C)]
pub struct Overlapped {
    /// The base [`OVERLAPPED`].
    pub base: OVERLAPPED,
    /// The unique ID of created driver.
    pub driver: RawFd,
}

impl fmt::Debug for Overlapped {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Overlapped")
            .field("base", &"OVERLAPPED")
            .field("driver", &self.driver)
            .finish()
    }
}

impl Overlapped {
    pub(crate) fn new(driver: RawFd) -> Self {
        Self {
            base: unsafe { std::mem::zeroed() },
            driver,
        }
    }
}

// SAFETY: neither field of `OVERLAPPED` is used
unsafe impl Send for Overlapped {}
unsafe impl Sync for Overlapped {}

/// Translate a Win32 error code to the error code reported by the equivalent
/// Winsock call.
#[inline]
fn win32_to_wsa(error: u32) -> u32 {
    match error {
        ERROR_NETNAME_DELETED | ERROR_PORT_UNREACHABLE => WSAECONNRESET as _,
        ERROR_CONNECTION_REFUSED => WSAECONNREFUSED as _,
        ERROR_CONNECTION_ABORTED => WSAECONNABORTED as _,
        ERROR_ADDRESS_ALREADY_ASSOCIATED => WSAEADDRINUSE as _,
        ERROR_ADDRESS_NOT_ASSOCIATED => WSAEADDRNOTAVAIL as _,
        ERROR_CONNECTION_INVALID => WSAENOTCONN as _,
        ERROR_CONNECTION_ACTIVE => WSAEISCONN as _,
        ERROR_GRACEFUL_DISCONNECT => WSAEDISCON as _,
        ERROR_HOST_UNREACHABLE => WSAEHOSTUNREACH as _,
        ERROR_NETWORK_UNREACHABLE | ERROR_PROTOCOL_UNREACHABLE => WSAENETUNREACH as _,
        ERROR_HOST_DOWN => WSAEHOSTDOWN as _,
        _ => error,
    }
}

#[inline]
fn winapi_poll_result(transferred: u32, error: u32) -> Poll<io::Result<usize>> {
    assert_ne!(error, 0);
    match error {
        ERROR_IO_PENDING => Poll::Pending,
        ERROR_IO_INCOMPLETE
        | ERROR_HANDLE_EOF
        | ERROR_BROKEN_PIPE
        | ERROR_PIPE_CONNECTED
        | ERROR_PIPE_NOT_CONNECTED
        | ERROR_NO_DATA
        | ERROR_MORE_DATA => Poll::Ready(Ok(transferred as _)),
        _ => Poll::Ready(Err(io::Error::from_raw_os_error(win32_to_wsa(error) as _))),
    }
}

#[inline]
pub fn winapi_result(transferred: u32, error: u32) -> io::Result<usize> {
    match winapi_poll_result(transferred, error) {
        Poll::Ready(res) => res,
        Poll::Pending => Err(io::Error::from_raw_os_error(ERROR_IO_PENDING as _)),
    }
}

#[inline]
pub fn win32_result(res: i32, transferred: u32) -> Poll<io::Result<usize>> {
    if res == 0 {
        winapi_poll_result(transferred, unsafe { GetLastError() })
    } else {
        Poll::Ready(Ok(transferred as _))
    }
}

#[inline]
pub fn winsock_result(res: i32, transferred: u32) -> Poll<io::Result<usize>> {
    if res != 0 {
        winapi_poll_result(transferred, unsafe { WSAGetLastError() as _ })
    } else {
        Poll::Ready(Ok(transferred as _))
    }
}

#[inline]
pub fn cancel(handle: RawFd, optr: *mut OVERLAPPED) -> io::Result<()> {
    match syscall!(BOOL, CancelIoEx(handle as _, optr)) {
        Ok(_) => Ok(()),
        Err(e) => {
            if e.raw_os_error() == Some(ERROR_NOT_FOUND as _) {
                Ok(())
            } else {
                Err(e)
            }
        }
    }
}

pub fn get_wsa_fn<F>(handle: RawFd, fguid: GUID) -> io::Result<Option<F>> {
    let mut fptr = None;
    let mut returned = 0;
    syscall!(
        SOCKET,
        WSAIoctl(
            handle as _,
            SIO_GET_EXTENSION_FUNCTION_POINTER,
            std::ptr::addr_of!(fguid).cast(),
            std::mem::size_of_val(&fguid) as _,
            std::ptr::addr_of_mut!(fptr).cast(),
            std::mem::size_of::<F>() as _,
            &mut returned,
            ptr::null_mut(),
            None,
        )
    )?;
    Ok(fptr)
}
