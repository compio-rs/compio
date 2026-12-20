use std::mem::{MaybeUninit, zeroed};

use libc::{in_addr, in_pktinfo};

use super::super::{AncillaryData, CodecError, copy_from_bytes, copy_to_bytes};

impl AncillaryData for in_pktinfo {
    fn encode(&self, buffer: &mut [MaybeUninit<u8>]) -> Result<(), CodecError> {
        let mut pktinfo: in_pktinfo = unsafe { zeroed() };
        pktinfo.ipi_ifindex = self.ipi_ifindex;
        pktinfo.ipi_spec_dst.s_addr = self.ipi_spec_dst.s_addr;
        pktinfo.ipi_addr.s_addr = self.ipi_addr.s_addr;
        unsafe { copy_to_bytes(&pktinfo, buffer) }
    }

    fn decode(buffer: &[u8]) -> Result<Self, CodecError> {
        let pktinfo: in_pktinfo = unsafe { copy_from_bytes(buffer) }?;
        Ok(in_pktinfo {
            ipi_ifindex: pktinfo.ipi_ifindex,
            ipi_spec_dst: in_addr {
                s_addr: pktinfo.ipi_spec_dst.s_addr,
            },
            ipi_addr: in_addr {
                s_addr: pktinfo.ipi_addr.s_addr,
            },
        })
    }
}
