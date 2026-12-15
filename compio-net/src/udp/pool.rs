use std::{borrow::Borrow, io, net::SocketAddr};

use compio_buf::{BufResult, IoBuf, IoBufMut, IoVectoredBuf, IoVectoredBufMut};
use compio_driver::{
    BufferPoolHandle, BufferRef,
    op::{RecvFromMultiResult, RecvMsgMultiResult},
};
use compio_io::ancillary::ReturnFlags;
use compio_runtime::WithBufferPool;
use futures_util::Stream;

use super::UdpSocket;
use crate::ToSocketAddrsAsync;

impl<S: Borrow<UdpSocket>, P: Borrow<BufferPoolHandle>> AsRef<UdpSocket> for WithBufferPool<S, P> {
    fn as_ref(&self) -> &UdpSocket {
        S::borrow(self.get_ref())
    }
}

// Each forwarding method borrows the outer registration. Address conversion,
// ancillary parsing and error handling stay in the original UdpSocket method.
macro_rules! forward_udp {
    ($( $(#[$doc:meta])* fn $method:ident $(<$($gen:ident: $bound:path),+>)?
        ($($arg:ident: $ty:ty),*) -> $result:ty; )*) => {
        /// UDP operations on a socket bound with [`BufferPoolExt::with_buffer_pool`].
        ///
        /// These operations borrow the wrapper, keeping its pool registration
        /// alive until their futures or streams are dropped. Use `get_ref()`
        /// for synchronous socket configuration, and `map(UdpSocket::close)` to
        /// close the socket while retaining its registration.
        ///
        /// ```no_run
        /// use compio_net::{UdpSocket, UdpSocketPoolExt as _};
        /// use compio_runtime::{BufferPoolConfig, BufferPoolExt as _, Runtime};
        /// # Runtime::new().unwrap().block_on(async {
        /// let pool = Runtime::current().buffer_group().claim(
        ///     BufferPoolConfig::new().size(128).buffer_len(65536),
        /// )?;
        /// let socket = UdpSocket::bind("127.0.0.1:0").await?.with_buffer_pool(pool);
        /// // The registration moves with the socket into a local 'static task.
        /// compio_runtime::spawn(async move { socket.recv_from_managed(0).await }).detach();
        /// # Ok::<_, std::io::Error>(())
        /// # });
        /// ```
        ///
        /// [`BufferPoolExt::with_buffer_pool`]: compio_runtime::BufferPoolExt::with_buffer_pool
        pub trait UdpSocketPoolExt: AsRef<UdpSocket> + AsRef<BufferPoolHandle> {
            $($(#[$doc])* fn $method $(<$($gen: $bound),+>)? (&self, $($arg: $ty),*) -> $result {
                WithBufferPool::new(
                    AsRef::<UdpSocket>::as_ref(self),
                    AsRef::<BufferPoolHandle>::as_ref(self),
                ).map(|socket| socket.$method($($arg),*))
            })*
        }

        impl<T: AsRef<UdpSocket> + AsRef<BufferPoolHandle>> UdpSocketPoolExt for T {}
    };
}

forward_udp! {
    /// Receive into a managed buffer using the bound pool.
    fn recv_managed(len: usize) -> impl Future<Output = io::Result<Option<BufferRef>>>;
    /// Receive repeatedly into managed buffers using the bound pool.
    fn recv_multi(len: usize) -> impl Stream<Item = io::Result<BufferRef>>;
    /// Receive a managed datagram and its sender address.
    fn recv_from_managed(len: usize) -> impl Future<Output = io::Result<Option<(BufferRef, SocketAddr)>>>;
    /// Receive managed datagrams and sender addresses repeatedly.
    fn recv_from_multi() -> impl Stream<Item = io::Result<RecvFromMultiResult>>;
    /// Receive a managed datagram with ancillary data.
    fn recv_msg_managed<C: IoBufMut>(len: usize, control: C) -> impl Future<Output = io::Result<Option<(BufferRef, C, SocketAddr, ReturnFlags)>>>;
    /// Receive managed datagrams with ancillary data repeatedly.
    fn recv_msg_multi(control_len: usize) -> impl Stream<Item = io::Result<RecvMsgMultiResult>>;
    /// Forward [`UdpSocket::recv`].
    fn recv<B: IoBufMut>(buffer: B) -> impl Future<Output = BufResult<usize, B>>;
    /// Forward [`UdpSocket::recv_vectored`].
    fn recv_vectored<B: IoVectoredBufMut>(buffer: B) -> impl Future<Output = BufResult<usize, B>>;
    /// Forward [`UdpSocket::recv_from`].
    fn recv_from<B: IoBufMut>(buffer: B) -> impl Future<Output = BufResult<(usize, SocketAddr), B>>;
    /// Forward [`UdpSocket::recv_from_vectored`].
    fn recv_from_vectored<B: IoVectoredBufMut>(buffer: B) -> impl Future<Output = BufResult<(usize, SocketAddr), B>>;
    /// Forward [`UdpSocket::recv_msg`].
    fn recv_msg<B: IoBufMut, C: IoBufMut>(buffer: B, control: C) -> impl Future<Output = BufResult<(usize, usize, SocketAddr, ReturnFlags), (B, C)>>;
    /// Forward [`UdpSocket::recv_msg_vectored`].
    fn recv_msg_vectored<B: IoVectoredBufMut, C: IoBufMut>(buffer: B, control: C) -> impl Future<Output = BufResult<(usize, usize, SocketAddr, ReturnFlags), (B, C)>>;
    /// Forward [`UdpSocket::send`].
    fn send<B: IoBuf>(buffer: B) -> impl Future<Output = BufResult<usize, B>>;
    /// Forward [`UdpSocket::send_vectored`].
    fn send_vectored<B: IoVectoredBuf>(buffer: B) -> impl Future<Output = BufResult<usize, B>>;
    /// Forward [`UdpSocket::send_to`].
    fn send_to<B: IoBuf>(buffer: B, addr: impl ToSocketAddrsAsync) -> impl Future<Output = BufResult<usize, B>>;
    /// Forward [`UdpSocket::send_to_vectored`].
    fn send_to_vectored<B: IoVectoredBuf>(buffer: B, addr: impl ToSocketAddrsAsync) -> impl Future<Output = BufResult<usize, B>>;
    /// Forward [`UdpSocket::send_msg`].
    fn send_msg<B: IoBuf, C: IoBuf>(buffer: B, control: C, addr: impl ToSocketAddrsAsync) -> impl Future<Output = BufResult<usize, (B, C)>>;
    /// Forward [`UdpSocket::send_msg_vectored`].
    fn send_msg_vectored<B: IoVectoredBuf, C: IoBuf>(buffer: B, control: C, addr: impl ToSocketAddrsAsync) -> impl Future<Output = BufResult<usize, (B, C)>>;
    /// Forward [`UdpSocket::send_zerocopy`].
    fn send_zerocopy<B: IoBuf>(buffer: B) -> impl Future<Output = BufResult<usize, impl Future<Output = B>>>;
    /// Forward [`UdpSocket::send_zerocopy_vectored`].
    fn send_zerocopy_vectored<B: IoVectoredBuf>(buffer: B) -> impl Future<Output = BufResult<usize, impl Future<Output = B>>>;
    /// Forward [`UdpSocket::send_to_zerocopy`].
    fn send_to_zerocopy<A: ToSocketAddrsAsync, B: IoBuf>(buffer: B, addr: A) -> impl Future<Output = BufResult<usize, impl Future<Output = B>>>;
    /// Forward [`UdpSocket::send_to_zerocopy_vectored`].
    fn send_to_zerocopy_vectored<A: ToSocketAddrsAsync, B: IoVectoredBuf>(buffer: B, addr: A) -> impl Future<Output = BufResult<usize, impl Future<Output = B>>>;
    /// Forward [`UdpSocket::send_msg_zerocopy`].
    fn send_msg_zerocopy<A: ToSocketAddrsAsync, B: IoBuf, C: IoBuf>(buffer: B, control: C, addr: A) -> impl Future<Output = BufResult<usize, impl Future<Output = (B, C)>>>;
    /// Forward [`UdpSocket::send_msg_zerocopy_vectored`].
    fn send_msg_zerocopy_vectored<A: ToSocketAddrsAsync, B: IoVectoredBuf, C: IoBuf>(buffer: B, control: C, addr: A) -> impl Future<Output = BufResult<usize, impl Future<Output = (B, C)>>>;
}
