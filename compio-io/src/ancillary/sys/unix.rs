use std::mem::{MaybeUninit, zeroed};

pub(crate) use libc::{CMSG_DATA, CMSG_FIRSTHDR, CMSG_LEN, CMSG_NXTHDR, CMSG_SPACE, cmsghdr};
use libc::{in_addr, in6_addr, in6_pktinfo, msghdr};

use super::super::{AncillaryData, CodecError, copy_from_bytes, copy_to_bytes};

pub(crate) fn msghdr_from_raw(ptr: *const u8, len: usize) -> msghdr {
    let mut msg: msghdr = unsafe { zeroed() };
    msg.msg_control = ptr as _;
    msg.msg_controllen = len as _;
    msg
}

impl AncillaryData for in_addr {
    fn encode(&self, buffer: &mut [MaybeUninit<u8>]) -> Result<(), CodecError> {
        unsafe { copy_to_bytes(self, buffer) }
    }

    fn decode(buffer: &[u8]) -> Result<Self, CodecError> {
        unsafe { copy_from_bytes(buffer) }
    }
}

impl AncillaryData for in6_pktinfo {
    fn encode(&self, buffer: &mut [MaybeUninit<u8>]) -> Result<(), CodecError> {
        let mut pktinfo: in6_pktinfo = unsafe { zeroed() };
        pktinfo.ipi6_ifindex = self.ipi6_ifindex;
        pktinfo.ipi6_addr.s6_addr = self.ipi6_addr.s6_addr;
        unsafe { copy_to_bytes(&pktinfo, buffer) }
    }

    fn decode(buffer: &[u8]) -> Result<Self, CodecError> {
        let pktinfo: in6_pktinfo = unsafe { copy_from_bytes(buffer) }?;
        Ok(in6_pktinfo {
            ipi6_ifindex: pktinfo.ipi6_ifindex,
            ipi6_addr: in6_addr {
                s6_addr: pktinfo.ipi6_addr.s6_addr,
            },
        })
    }
}
