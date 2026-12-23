use std::{mem::MaybeUninit, slice};

use super::{AncillaryData, CodecError};

cfg_select! {
    windows => {
        mod windows;
        pub(super) use windows::*;
    }
    any(target_os = "linux", target_os = "android") => {
        mod linux;
        mod unix;
        pub(super) use unix::*;
    }
    unix => {
        mod unix;
        pub(super) use unix::*;
    }
    _ => {
        compile_error!("Unsupported platform");
    }
}

#[allow(clippy::unnecessary_cast)]
pub(super) const fn space(len: usize) -> Option<usize> {
    // SAFETY: Empty and one-byte messages fit on every supported platform.
    let (header, one) = unsafe { (CMSG_LEN(0) as usize, CMSG_SPACE(1) as usize) };
    let Some(required) = header.checked_add(len) else {
        return None;
    };

    // Reserve room for native alignment arithmetic before calling CMSG_SPACE.
    // A one-byte payload has maximum padding when aligned separately.
    if len > u32::MAX as usize - (one - 1) {
        return None;
    }

    // SAFETY: The payload fits the argument and native alignment arithmetic.
    // Some platforms align the whole message instead, then narrow to c_uint.
    let padded = unsafe { CMSG_SPACE(len as _) as usize };
    if padded < required || padded > u32::MAX as usize {
        return None;
    }
    Some(padded)
}

pub(crate) struct CMsgRef<'a>(&'a cmsghdr, &'a [u8]);

impl CMsgRef<'_> {
    pub(crate) fn level(&self) -> i32 {
        self.0.cmsg_level as _
    }

    pub(crate) fn ty(&self) -> i32 {
        self.0.cmsg_type as _
    }

    pub(crate) fn len(&self) -> usize {
        self.0.cmsg_len as _
    }

    pub(crate) fn decode_data<T: AncillaryData>(&self) -> Result<T, CodecError> {
        T::decode(self.1)
    }
}

pub(crate) struct CMsgMut<'a>(&'a mut cmsghdr, &'a mut [MaybeUninit<u8>]);

impl CMsgMut<'_> {
    pub(crate) fn set_level(&mut self, level: i32) {
        self.0.cmsg_level = level as _;
    }

    pub(crate) fn set_ty(&mut self, ty: i32) {
        self.0.cmsg_type = ty as _;
    }

    pub(crate) fn encode_data<T: AncillaryData>(&mut self, value: &T) -> Result<(), CodecError> {
        debug_assert_eq!(self.1.len(), T::SIZE);
        // SAFETY: The builder checked the padded message size before creating
        // this slice.
        self.0.cmsg_len = unsafe { CMSG_LEN(T::SIZE as _) } as _;
        value.encode(self.1)
    }
}

pub(crate) struct CMsgIter {
    len: usize,
    offset: Option<usize>,
}

impl CMsgIter {
    /// An iterator over a buffer that holds no control message.
    pub(crate) fn empty() -> Self {
        Self {
            len: 0,
            offset: None,
        }
    }

    pub(crate) fn new(ptr: *const u8, len: usize) -> Self {
        assert!(len >= unsafe { CMSG_SPACE(0) as _ }, "buffer too short");
        assert!(ptr.cast::<cmsghdr>().is_aligned(), "misaligned buffer");

        let msg = msghdr_from_raw(ptr.cast_mut(), len);
        let first_cmsg = unsafe { CMSG_FIRSTHDR(&msg) };

        let offset = if first_cmsg.is_null() {
            None
        } else {
            Some(first_cmsg.addr() - ptr.addr())
        };
        Self { len, offset }
    }

    pub(crate) unsafe fn current<'a>(&self, ptr: *const u8) -> Option<CMsgRef<'a>> {
        let offset = self.offset?;
        let header = unsafe { ptr.add(offset).cast::<cmsghdr>().as_ref() }?;
        let data_offset = unsafe { CMSG_DATA(header) }.addr() - ptr.addr();
        let len: usize = header.cmsg_len as _;
        let data_len = len.saturating_sub(data_offset - offset);
        let buffer = unsafe { slice::from_raw_parts(ptr.add(data_offset), data_len) };
        Some(CMsgRef(header, buffer))
    }

    pub(crate) unsafe fn next(&mut self, ptr: *const u8) {
        if let Some(offset) = self.offset {
            let msg = msghdr_from_raw(ptr, self.len);
            let next_cmsg = unsafe { CMSG_NXTHDR(&msg, ptr.add(offset).cast()) };
            if next_cmsg.is_null() {
                self.offset = None;
            } else {
                self.offset = Some(next_cmsg.addr() - ptr.addr());
            }
        }
    }

    pub(crate) unsafe fn current_mut<'a, T: AncillaryData>(
        &self,
        ptr: *mut u8,
    ) -> Option<CMsgMut<'a>> {
        let offset = self.offset?;
        let header = unsafe { ptr.add(offset).cast::<cmsghdr>().as_mut() }?;
        let data_ptr = unsafe { CMSG_DATA(header) };
        // Retrieve the offset of the data pointer again to make miri happy.
        let data_offset = unsafe { data_ptr.offset_from(ptr) };
        let buffer = unsafe { slice::from_raw_parts_mut(ptr.offset(data_offset).cast(), T::SIZE) };
        Some(CMsgMut(header, buffer))
    }

    pub(crate) fn is_space_enough(&self, space: usize) -> bool {
        self.offset.is_some_and(|offset| space <= self.len - offset)
    }
}
