//! io-uring operations on pools whose buffers are popped in user space.

use compio_buf::IoBufMut;

use super::{fallback::*, recv_msg::Region};
use crate::{
    AsFd, AsSocketState, BufferRef, IourOpCode as OpCode, OpEntry,
    op::RecvMsg,
    sys::{
        op::{Read, ReadAt, Recv, RecvFrom},
        prelude::*,
    },
};

macro_rules! delegate {
    (<$($g:ident: $b:ident),*> $ty:ty => $inner:ty $(, $len:ident)?) => {
        unsafe impl<$($g: $b),*> OpCode for $ty {
            type Control = <$inner as OpCode>::Control;

            unsafe fn init(&mut self, ctrl: &mut Self::Control) {
                unsafe { self.op.init(ctrl) }
            }

            fn create_entry(&mut self, ctrl: &mut Self::Control) -> OpEntry {
                self.op.create_entry(ctrl)
            }

            fn create_entry_fallback(&mut self, ctrl: &mut Self::Control) -> OpEntry {
                self.op.create_entry_fallback(ctrl)
            }

            fn call_blocking(&mut self, ctrl: &mut Self::Control) -> io::Result<usize> {
                self.op.call_blocking(ctrl)
            }

            unsafe fn set_result(
                &mut self,
                ctrl: &mut Self::Control,
                result: &io::Result<usize>,
                extra: &crate::Extra,
            ) {
                unsafe { self.op.set_result(ctrl, result, extra) };
                $(if let Ok(result) = result {
                    self.$len = *result;
                })?
            }
        }
    };
}

delegate!(<S: AsFd> ReadManagedAt<S> => ReadAt<BufferRef, S>);
delegate!(<S: AsFd> ReadManaged<S> => Read<BufferRef, S>);
delegate!(<S: AsSocketState> RecvManaged<S> => Recv<BufferRef, S>);
delegate!(<S: AsSocketState> RecvFromManaged<S> => RecvFrom<BufferRef, S>);
delegate!(<C: IoBufMut, S: AsSocketState> RecvMsgManaged<C, S> => RecvMsg<[BufferRef; 1], C, S>);
delegate!(<S: AsSocketState> RecvFromMulti<S> => RecvFromManaged<S>, len);
delegate!(<S: AsSocketState> RecvMsgMulti<S> => RecvMsg<[Region; 1], Region, S>, len);
