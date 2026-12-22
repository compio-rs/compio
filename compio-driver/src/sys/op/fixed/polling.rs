use super::*;
cfg_select! {
    not(fusion) => {
        use crate::FixedRef;
    }
    _ => {}
}

macro_rules! impl_polling {
    ($name:ident, $ordinary:ident, $bound:ident) => {
        // SAFETY: Forward the polling decision, control and operation together,
        // including platform-specific AIO state for positional operations.
        unsafe impl<B: FixedBuf + $bound, S: AsFd> crate::PollOpCode for $name<B, S> {
            type Control = <crate::sys::op::$ordinary<B, S> as crate::PollOpCode>::Control;

            cfg_select! {
                not(fusion) => {
                    fn fixed_buffer(&self) -> Option<&FixedRef> {
                        Some(self.0.buffer.fixed_buffer())
                    }
                }
                _ => {}
            }

            unsafe fn init(&mut self, ctrl: &mut Self::Control) {
                unsafe { crate::PollOpCode::init(&mut self.0, ctrl) }
            }

            fn pre_submit(&mut self, ctrl: &mut Self::Control) -> io::Result<crate::Decision> {
                self.0.pre_submit(ctrl)
            }

            fn op_type(&mut self, ctrl: &mut Self::Control) -> Option<crate::OpType> {
                self.0.op_type(ctrl)
            }

            fn operate(&mut self, ctrl: &mut Self::Control) -> Poll<io::Result<usize>> {
                self.0.operate(ctrl)
            }
        }
    };
}

impl_polling!(ReadFixed, Read, IoBufMut);
impl_polling!(WriteFixed, Write, IoBuf);
impl_polling!(ReadFixedAt, ReadAt, IoBufMut);
impl_polling!(WriteFixedAt, WriteAt, IoBuf);
