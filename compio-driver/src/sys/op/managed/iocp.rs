use windows_sys::Win32::System::IO::OVERLAPPED;

use crate::{AsSocketState, OpCode, sys::op::*};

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

            unsafe fn operate(&mut self, control: &mut Self::Control, optr: *mut OVERLAPPED) -> Poll<io::Result<usize>> {
                unsafe { self.op.operate(control, optr) }
            }

            fn cancel(&mut self, control: &mut Self::Control, optr: *mut OVERLAPPED) -> io::Result<()> {
                self.op.cancel(control, optr)
            }

            unsafe fn set_result(&mut self, control: &mut Self::Control, result: &io::Result<usize>, extra: &crate::Extra) {
                unsafe { self.op.set_result(control, result, extra) };
                $(if let Ok(len) = result { self.$len = *len; })?
            }
        }
    };
}

managed_op!(<S: AsFd> ReadManagedAt, (), pool);
managed_op!(<S: AsFd> ReadManaged, (), pool);
managed_op!(<S: AsFd> RecvManaged, RecvControl, pool);
managed_op!(<S: AsFd> RecvFromManaged, RecvFromControl, pool);
managed_op!(<C: IoBufMut, S: AsSocketState> RecvMsgManaged, RecvMsgControl, pool);
managed_op!(<S: AsFd> RecvFromMulti, RecvFromControl, op.pool, len);
managed_op!(<S: AsSocketState> RecvMsgMulti, RecvMsgControl, op.pool, len);
