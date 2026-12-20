#![allow(non_snake_case)]

use std::{mem::MaybeUninit, ptr::null_mut};

pub(crate) use windows_sys::Win32::Networking::WinSock::CMSGHDR as cmsghdr;
use windows_sys::Win32::Networking::WinSock::{
    CMSGHDR, IN_ADDR, IN_ADDR_0, IN_PKTINFO, IN6_ADDR, IN6_ADDR_0, IN6_PKTINFO, WSABUF, WSAMSG,
};

use super::super::{AncillaryData, CodecError, copy_from_bytes, copy_to_bytes};

const fn CMSG_ALIGN(length: usize) -> usize {
    (length + align_of::<CMSGHDR>() - 1) & !(align_of::<CMSGHDR>() - 1)
}

const WSA_CMSGDATA_OFFSET: usize = CMSG_ALIGN(size_of::<CMSGHDR>());

pub(crate) unsafe fn CMSG_DATA(cmsg: *const CMSGHDR) -> *mut u8 {
    unsafe { cmsg.offset(1) as *mut u8 }
}

pub(crate) const unsafe fn CMSG_SPACE(length: usize) -> usize {
    WSA_CMSGDATA_OFFSET + CMSG_ALIGN(length)
}

pub(crate) const unsafe fn CMSG_LEN(length: usize) -> usize {
    WSA_CMSGDATA_OFFSET + length
}

pub(crate) unsafe fn CMSG_FIRSTHDR(msg: *const WSAMSG) -> *mut CMSGHDR {
    unsafe {
        if (*msg).Control.len as usize >= size_of::<CMSGHDR>() {
            (*msg).Control.buf as _
        } else {
            null_mut()
        }
    }
}

pub(crate) unsafe fn CMSG_NXTHDR(msg: *const WSAMSG, cmsg: *const CMSGHDR) -> *mut CMSGHDR {
    unsafe {
        if cmsg.is_null() {
            CMSG_FIRSTHDR(msg)
        } else {
            let next = cmsg
                .cast::<u8>()
                .wrapping_add(CMSG_ALIGN((*cmsg).cmsg_len))
                .cast::<CMSGHDR>();
            let end = (*msg).Control.buf.addr() + (*msg).Control.len as usize;
            if next.addr() + size_of::<CMSGHDR>() > end {
                null_mut()
            } else {
                next.cast_mut()
            }
        }
    }
}

pub(crate) fn msghdr_from_raw(ptr: *const u8, len: usize) -> WSAMSG {
    WSAMSG {
        Control: WSABUF {
            len: len as _,
            buf: ptr as _,
        },
        ..unsafe { std::mem::zeroed() }
    }
}

impl AncillaryData for IN_PKTINFO {
    fn encode(&self, buffer: &mut [MaybeUninit<u8>]) -> Result<(), CodecError> {
        let mut pktinfo: IN_PKTINFO = unsafe { std::mem::zeroed() };
        unsafe {
            pktinfo.ipi_addr.S_un.S_addr = self.ipi_addr.S_un.S_addr;
        }
        pktinfo.ipi_ifindex = self.ipi_ifindex;
        unsafe { copy_to_bytes(&pktinfo, buffer) }
    }

    fn decode(buffer: &[u8]) -> Result<Self, CodecError> {
        let pktinfo: IN_PKTINFO = unsafe { copy_from_bytes(buffer) }?;
        Ok(IN_PKTINFO {
            ipi_addr: IN_ADDR {
                S_un: IN_ADDR_0 {
                    S_addr: unsafe { pktinfo.ipi_addr.S_un.S_addr },
                },
            },
            ipi_ifindex: pktinfo.ipi_ifindex,
        })
    }
}

impl AncillaryData for IN6_PKTINFO {
    fn encode(&self, buffer: &mut [MaybeUninit<u8>]) -> Result<(), CodecError> {
        let mut pktinfo: IN6_PKTINFO = unsafe { std::mem::zeroed() };
        unsafe {
            pktinfo.ipi6_addr.u.Byte = self.ipi6_addr.u.Byte;
        }
        pktinfo.ipi6_ifindex = self.ipi6_ifindex;
        unsafe { copy_to_bytes(&pktinfo, buffer) }
    }

    fn decode(buffer: &[u8]) -> Result<Self, CodecError> {
        let pktinfo: IN6_PKTINFO = unsafe { copy_from_bytes(buffer) }?;
        Ok(IN6_PKTINFO {
            ipi6_addr: IN6_ADDR {
                u: IN6_ADDR_0 {
                    Byte: unsafe { pktinfo.ipi6_addr.u.Byte },
                },
            },
            ipi6_ifindex: pktinfo.ipi6_ifindex,
        })
    }
}
