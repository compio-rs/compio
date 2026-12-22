use io_uring::{opcode, types::Fd};

use super::*;
use crate::FixedRef;

macro_rules! impl_iour {
    (@offset $op:ident) => { u64::MAX };
    (@offset $op:ident, $offset:ident) => { $op.0.$offset };
    ($name:ident, $opcode:ident, $bound:ident, $slice:ident $(, $offset:ident)?) => {
        // SAFETY: The proactor validates pool identity before submission, and
        // the operation owns both the descriptor and slot until completion.
        unsafe impl<B: FixedBuf + $bound, S: AsFd> crate::IourOpCode for $name<B, S> {
            type Control = ();

            fn fixed_buffer(&self) -> Option<&FixedRef> {
                Some(self.0.buffer.fixed_buffer())
            }

            fn create_entry(&mut self, _: &mut ()) -> crate::OpEntry {
                let index = self.0.buffer.fixed_buffer().index();
                let slice = self.0.buffer.$slice();
                opcode::$opcode::new(
                    Fd(self.0.fd.as_fd().as_raw_fd()),
                    slice.ptr() as _,
                    slice.len() as u32,
                    index,
                )
                .offset(impl_iour!(@offset self $(, $offset)?))
                .build()
                .into()
            }

            fn create_entry_fallback(&mut self, ctrl: &mut ()) -> crate::OpEntry {
                self.0.create_entry(ctrl)
            }
        }
    };
}

impl_iour!(ReadFixed, ReadFixed, IoBufMut, sys_slice_mut);
impl_iour!(WriteFixed, WriteFixed, IoBuf, sys_slice);
impl_iour!(ReadFixedAt, ReadFixed, IoBufMut, sys_slice_mut, offset);
impl_iour!(WriteFixedAt, WriteFixed, IoBuf, sys_slice, offset);
