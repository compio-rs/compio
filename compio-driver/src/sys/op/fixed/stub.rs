use super::*;
use crate::FixedRef;

macro_rules! impl_stub {
    ($name:ident, $bound:ident) => {
        impl<B: FixedBuf + $bound, S: AsFd> crate::OpCode for $name<B, S> {
            type Control = ();

            fn fixed_buffer(&self) -> Option<&FixedRef> {
                Some(self.0.buffer.fixed_buffer())
            }
        }
    };
}

impl_stub!(ReadFixed, IoBufMut);
impl_stub!(WriteFixed, IoBuf);
impl_stub!(ReadFixedAt, IoBufMut);
impl_stub!(WriteFixedAt, IoBuf);
