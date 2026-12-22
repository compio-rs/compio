use windows_sys::Win32::System::IO::OVERLAPPED;

use super::*;
use crate::FixedRef;

macro_rules! impl_windows {
    ($name:ident, $bound:ident) => {
        // SAFETY: Use the ordinary overlapped operation and cancel it with the
        // same OVERLAPPED pointer that was passed to operate.
        unsafe impl<B: FixedBuf + $bound, S: AsFd> crate::OpCode for $name<B, S> {
            type Control = ();

            fn fixed_buffer(&self) -> Option<&FixedRef> {
                Some(self.0.buffer.fixed_buffer())
            }

            unsafe fn operate(
                &mut self,
                ctrl: &mut (),
                optr: *mut OVERLAPPED,
            ) -> Poll<io::Result<usize>> {
                unsafe { self.0.operate(ctrl, optr) }
            }

            fn cancel(&mut self, ctrl: &mut (), optr: *mut OVERLAPPED) -> io::Result<()> {
                self.0.cancel(ctrl, optr)
            }
        }
    };
}

impl_windows!(ReadFixed, IoBufMut);
impl_windows!(WriteFixed, IoBuf);
impl_windows!(ReadFixedAt, IoBufMut);
impl_windows!(WriteFixedAt, IoBuf);
