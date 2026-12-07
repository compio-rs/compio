use super::fallback::*;
use crate::{Decision, OpType, PollOpCode as OpCode, op::RecvMsgControl, sys::prelude::*};

// Managed operations delegate to the same buffered operations; multishot
// fallbacks additionally remember the completed payload length.
macro_rules! managed_op {
    (<$($ty:ident: $bound:ident),+> $name:ident, $control:ty, $($pool:ident).+ $(, $len:ident)?) => {
        unsafe impl<$($ty: $bound),+> OpCode for $name<$($ty),+> {
            type Control = $control;

            fn buffer_pool(&self) -> Option<&crate::BufferPool> {
                Some(&self.$($pool).+)
            }

            unsafe fn init(&mut self, control: &mut Self::Control) {
                unsafe { self.op.init(control) }
            }

            fn pre_submit(&mut self, control: &mut Self::Control) -> io::Result<Decision> {
                self.op.pre_submit(control)
            }

            fn op_type(&mut self, control: &mut Self::Control) -> Option<OpType> {
                self.op.op_type(control)
            }

            fn operate(&mut self, control: &mut Self::Control) -> Poll<io::Result<usize>> {
                self.op.operate(control)
            }

            unsafe fn set_result(&mut self, control: &mut Self::Control, result: &io::Result<usize>, extra: &crate::Extra) {
                unsafe { self.op.set_result(control, result, extra) };
                $(if let Ok(len) = result { self.$len = *len; })?
            }
        }
    };
}

managed_op!(<S: AsFd> ReadManaged, (), pool);
managed_op!(<S: AsFd> ReadManagedAt, AioControl, pool);
managed_op!(<S: AsFd> RecvManaged, (), pool);
managed_op!(<S: AsFd> RecvFromManaged, (), pool);
managed_op!(<C: IoBufMut, S: AsFd> RecvMsgManaged, RecvMsgControl, pool);
managed_op!(<S: AsFd> RecvFromMulti, (), op.pool, len);
managed_op!(<S: AsFd> RecvMsgMulti, RecvMsgControl, op.pool, len);
