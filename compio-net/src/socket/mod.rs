use std::{
    future::Future,
    io,
    mem::{ManuallyDrop, MaybeUninit},
    ops::Deref,
    pin::Pin,
    task::{Context, Poll},
};

use compio_buf::{
    BufResult, IntoInner, IoBuf, IoBufMut, IoVectoredBuf, IoVectoredBufMut, SetLenExt, buf_try,
};
#[cfg(windows)]
use compio_driver::op::Disconnect;
#[cfg(unix)]
use compio_driver::op::{Bind, CreateSocket, Listen, ShutdownSocket, recv_msg_batch};
use compio_driver::{
    AsFd, AsRawFd, BorrowedFd, BufferRef, OpCode, RawFd, ResultTakeBuffer, SharedFd, TakeBuffer,
    ToSharedFd,
    op::{
        Accept, BufResultExt, CloseSocket, Connect, Recv, RecvFlags, RecvFrom, RecvFromManaged,
        RecvFromMulti, RecvFromMultiResult, RecvFromVectored, RecvManaged, RecvMsg, RecvMsgManaged,
        RecvMsgMulti, RecvMsgMultiResult, RecvMulti, RecvResultExt, RecvVectored, ReturnFlags,
        Send, SendFlags, SendMsg, SendMsgZc, SendTo, SendToVectored, SendToVectoredZc, SendToZc,
        SendVectored, SendVectoredZc, SendZc, VecBufResultExt,
    },
    syscall,
};
use compio_runtime::{Attacher, Runtime, SubmitMulti, SubmitMultiStream, fd::PollFd};
use futures_util::{Stream, StreamExt};
use pin_project_lite::pin_project;
use socket2::{Domain, Protocol, SockAddr, Socket as Socket2, Type};
use sys::SocketState;

use crate::Incoming;

cfg_select! {
    any(
        target_os = "linux",
        target_os = "android",
        target_os = "hurd",
        target_os = "dragonfly",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "solaris",
        target_os = "illumos",
        target_os = "haiku",
        target_os = "nto",
        target_os = "cygwin"
    ) => {
        pub(crate) const MSG_NOSIGNAL: SendFlags =
            SendFlags::from_bits_retain(libc::MSG_NOSIGNAL as _);
    }
    _ => {
        pub(crate) const MSG_NOSIGNAL: SendFlags = SendFlags::empty();
    }
}

cfg_select! {
    windows => {
        #[path = "windows.rs"]
        mod sys;
    }
    target_os = "linux" => {
        #[path = "linux.rs"]
        mod sys;
    }
    _ => {
        #[path = "stub.rs"]
        mod sys;
    }
}

/// A socket handle together with the state that belongs to it.
#[derive(Debug)]
pub struct SocketWithState {
    inner: Socket2,
    #[allow(dead_code)]
    state: SocketState,
}

impl SocketWithState {
    fn new(inner: Socket2) -> Self {
        Self {
            inner,
            state: SocketState::new(),
        }
    }

    fn into_inner(self) -> Socket2 {
        self.inner
    }
}

impl Deref for SocketWithState {
    type Target = Socket2;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl AsRawFd for SocketWithState {
    fn as_raw_fd(&self) -> RawFd {
        self.inner.as_raw_fd()
    }
}

impl AsFd for SocketWithState {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.inner.as_fd()
    }
}

#[derive(Debug, Clone)]
pub struct Socket {
    pub(crate) socket: Attacher<SocketWithState>,
}

impl Socket {
    pub fn from_socket2(socket: Socket2) -> io::Result<Self> {
        Ok(Self {
            socket: Attacher::new(SocketWithState::new(socket))?,
        })
    }

    pub fn peer_addr(&self) -> io::Result<SockAddr> {
        self.socket.peer_addr()
    }

    pub fn local_addr(&self) -> io::Result<SockAddr> {
        self.socket.local_addr()
    }

    pub fn to_poll_fd(&self) -> io::Result<PollFd<SocketWithState>> {
        PollFd::from_shared_fd(self.to_shared_fd())
    }

    pub fn into_poll_fd(self) -> io::Result<PollFd<SocketWithState>> {
        PollFd::from_shared_fd(self.socket.into_inner())
    }

    #[cfg(windows)]
    pub async fn new(domain: Domain, ty: Type, protocol: Option<Protocol>) -> io::Result<Self> {
        Self::from_socket2(Socket2::new(domain, ty, protocol)?)
    }

    #[cfg(unix)]
    pub async fn new(domain: Domain, ty: Type, protocol: Option<Protocol>) -> io::Result<Self> {
        let op = CreateSocket::new(
            domain.into(),
            ty.into(),
            protocol.map(|p| p.into()).unwrap_or_default(),
        );
        let (_, op) = buf_try!(@try compio_runtime::submit(op).await);

        Self::from_socket2(op.into_inner())
    }

    pub async fn bind(&self, addr: &SockAddr) -> io::Result<()> {
        #[cfg(not(unix))]
        self.socket.bind(addr)?;
        #[cfg(unix)]
        {
            let op = Bind::new(self.to_shared_fd(), addr.clone());
            compio_runtime::submit(op).await.0?;
        }
        Ok(())
    }

    pub async fn listen(&self, backlog: i32) -> io::Result<()> {
        #[cfg(not(unix))]
        {
            self.socket.listen(backlog)
        }
        #[cfg(unix)]
        {
            let op = Listen::new(self.to_shared_fd(), backlog);
            compio_runtime::submit(op).await.0?;
            Ok(())
        }
    }

    pub fn connect(&self, addr: &SockAddr) -> io::Result<()> {
        self.socket.connect(addr)
    }

    pub async fn connect_async(&self, addr: &SockAddr) -> io::Result<()> {
        let op = Connect::new(self.to_shared_fd(), addr.clone());
        let (_, _op) = buf_try!(@try compio_runtime::submit(op).await);
        #[cfg(windows)]
        _op.update_context()?;
        Ok(())
    }

    #[cfg(windows)]
    pub async fn disconnect(&self) -> io::Result<()> {
        let op = Disconnect::new(self.to_shared_fd());
        compio_runtime::submit(op).await.0.map(|_| ())
    }

    #[cfg(unix)]
    pub async fn accept(&self) -> io::Result<(Self, SockAddr)> {
        let op = Accept::new(self.to_shared_fd());
        let (BufResult(res, op), extra) = compio_runtime::submit(op).with_extra().await;
        res?;
        extra.update_socket_state(&*self.socket);
        let (accept_sock, addr) = op.into_inner();
        let accept_sock = Self::from_socket2(accept_sock)?;
        Ok((accept_sock, addr))
    }

    #[cfg(windows)]
    pub async fn accept(&self) -> io::Result<(Self, SockAddr)> {
        let domain = self.local_addr()?.domain();
        let ty = self.socket.r#type()?;
        let protocol = self.socket.protocol()?;
        let accept_sock = Socket2::new(domain, ty, protocol)?;
        self.accept_with(Self::from_socket2(accept_sock)?).await
    }

    #[cfg(windows)]
    pub async fn accept_with(&self, accept_sock: Self) -> io::Result<(Self, SockAddr)> {
        let op = Accept::new(self.to_shared_fd(), accept_sock);
        let (_, op) = buf_try!(@try compio_runtime::submit(op).await);
        op.update_context()?;
        let (accept_sock, addr) = op.into_addr()?;
        Ok((accept_sock, addr))
    }

    pub fn incoming(&self) -> Incoming<'_> {
        Incoming::new(self)
    }

    pub fn close(self) -> impl Future<Output = io::Result<()>> {
        // Make sure that self won't be dropped after `close` called.
        // Users may call this method and drop the future immediately. In that
        // way the `close` should be cancelled.
        let this = ManuallyDrop::new(self);
        async move {
            let fd = ManuallyDrop::into_inner(this)
                .socket
                .into_inner()
                .take()
                .await;
            if let Some(fd) = fd {
                let op = CloseSocket::new(fd.into_inner().into());
                compio_runtime::submit(op).await.0?;
            }
            Ok(())
        }
    }

    #[cfg(unix)]
    async fn shutdown_impl(&self) -> io::Result<()> {
        let op = ShutdownSocket::new(self.to_shared_fd(), std::net::Shutdown::Write);
        compio_runtime::submit(op).await.0.map(|_| ())
    }

    #[cfg(windows)]
    async fn shutdown_impl(&self) -> io::Result<()> {
        self.socket.shutdown(std::net::Shutdown::Write)?;
        Ok(())
    }

    pub async fn shutdown(&self) -> io::Result<()> {
        match self.shutdown_impl().await {
            // The socket is not connected, so we can ignore this error.
            Err(e) if e.kind() == io::ErrorKind::NotConnected => Ok(()),
            res => res,
        }
    }

    pub async fn recv<B: IoBufMut>(&self, buffer: B, flags: RecvFlags) -> BufResult<usize, B> {
        let fd = self.to_shared_fd();
        let op = Recv::new(fd, buffer, flags);
        let (res, extra) = compio_runtime::submit(op).with_extra().await;
        extra.update_socket_state(&*self.socket);
        let res = res.into_inner();
        unsafe { res.map_advanced() }
    }

    pub async fn recv_vectored<V: IoVectoredBufMut>(
        &self,
        buffer: V,
        flags: RecvFlags,
    ) -> BufResult<usize, V> {
        let fd = self.to_shared_fd();
        let op = RecvVectored::new(fd, buffer, flags);
        let (res, extra) = compio_runtime::submit(op).with_extra().await;
        extra.update_socket_state(&*self.socket);
        let res = res.into_inner();
        unsafe { res.map_vec_advanced() }
    }

    pub async fn recv_managed(
        &self,
        len: usize,
        flags: RecvFlags,
    ) -> io::Result<Option<BufferRef>> {
        let fd = self.to_shared_fd();
        let (res, extra) = Runtime::with_current(|rt| {
            let buffer_pool = rt.current_buffer_pool()?;
            let op = RecvManaged::new(fd, &buffer_pool, len, flags)?;
            io::Result::Ok(rt.submit(op).with_extra())
        })?
        .await;

        extra.update_socket_state(&*self.socket);

        unsafe { res.take_buffer() }
    }

    pub fn recv_multi(
        &self,
        len: usize,
        flags: RecvFlags,
    ) -> impl Stream<Item = io::Result<BufferRef>> {
        let fd = self.to_shared_fd();
        // The runtime is looked up when polled: a `Runtime` held by a task
        // stops the runtime from dropping its tasks.
        SubmitMultiStream::new(move || {
            Runtime::with_current(|rt| {
                let buffer_pool = rt.current_buffer_pool()?;
                let op = RecvMulti::new(fd.clone(), &buffer_pool, len, flags)?;
                Ok(rt.submit_multi(op).into_managed(buffer_pool))
            })
        })
    }

    pub async fn send<T: IoBuf>(&self, buffer: T, flags: SendFlags) -> BufResult<usize, T> {
        let fd = self.to_shared_fd();
        let op = Send::new(fd, buffer, flags);
        compio_runtime::submit(op).await.into_inner()
    }

    pub async fn send_vectored<T: IoVectoredBuf>(
        &self,
        buffer: T,
        flags: SendFlags,
    ) -> BufResult<usize, T> {
        let fd = self.to_shared_fd();
        let op = SendVectored::new(fd, buffer, flags);
        compio_runtime::submit(op).await.into_inner()
    }

    pub async fn send_zerocopy<T: IoBuf>(
        &self,
        buf: T,
        flags: SendFlags,
    ) -> BufResult<usize, Zerocopy<SendZc<T, SharedFd<SocketWithState>>>> {
        submit_zerocopy(SendZc::new(self.to_shared_fd(), buf, flags)).await
    }

    pub async fn send_zerocopy_vectored<T: IoVectoredBuf>(
        &self,
        buf: T,
        flags: SendFlags,
    ) -> BufResult<usize, Zerocopy<SendVectoredZc<T, SharedFd<SocketWithState>>>> {
        submit_zerocopy(SendVectoredZc::new(self.to_shared_fd(), buf, flags)).await
    }

    pub async fn recv_from<T: IoBufMut>(
        &self,
        buffer: T,
        flags: RecvFlags,
    ) -> BufResult<(usize, Option<SockAddr>), T> {
        let fd = self.to_shared_fd();
        let op = RecvFrom::new(fd, buffer, flags);
        let (res, extra) = compio_runtime::submit(op).with_extra().await;
        extra.update_socket_state(&*self.socket);
        let res = res.into_inner().map_addr();
        unsafe { res.map_advanced() }
    }

    pub async fn recv_from_vectored<T: IoVectoredBufMut>(
        &self,
        buffer: T,
        flags: RecvFlags,
    ) -> BufResult<(usize, Option<SockAddr>), T> {
        let fd = self.to_shared_fd();
        let op = RecvFromVectored::new(fd, buffer, flags);
        let (res, extra) = compio_runtime::submit(op).with_extra().await;
        extra.update_socket_state(&*self.socket);
        let res = res.into_inner().map_addr();
        unsafe { res.map_vec_advanced() }
    }

    pub async fn recv_from_managed(
        &self,
        len: usize,
        flags: RecvFlags,
    ) -> io::Result<Option<(BufferRef, Option<SockAddr>)>> {
        let fd = self.to_shared_fd();
        let (inner, extra) = Runtime::with_current(|rt| {
            let buffer_pool = rt.current_buffer_pool()?;
            let op = RecvFromManaged::new(fd, &buffer_pool, len, flags)?;
            io::Result::Ok(rt.submit(op).with_extra())
        })?
        .await;
        extra.update_socket_state(&*self.socket);
        let (len, op) = buf_try!(@try inner);
        // Kernel returns 0 for the operation, drop the buffer and return
        // Ok(None)
        if len == 0 {
            return Ok(None);
        }
        let Some((mut buf, addr)) = op.take_buffer() else {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                format!("Read {len} bytes, but no buffer was selected by kernel"),
            ));
        };
        unsafe { buf.advance_to(len) };
        Ok(Some((buf, addr)))
    }

    pub fn recv_from_multi(
        &self,
        flags: RecvFlags,
    ) -> impl Stream<Item = io::Result<RecvFromMultiResult>> {
        let fd = self.to_shared_fd();
        // See `recv_multi`.
        SubmitMultiStream::new(move || {
            Runtime::with_current(|rt| {
                let buffer_pool = rt.current_buffer_pool()?;
                let op = RecvFromMulti::new(fd.clone(), &buffer_pool, flags)?;
                Ok(rt.submit_multi(op).into_managed(buffer_pool))
            })
        })
    }

    pub async fn recv_msg<T: IoBufMut, C: IoBufMut>(
        &self,
        buffer: T,
        control: C,
        flags: RecvFlags,
    ) -> BufResult<(usize, usize, Option<SockAddr>, ReturnFlags), (T, C)> {
        self.recv_msg_vectored([buffer], control, flags)
            .await
            .map_buffer(|([buffer], control)| (buffer, control))
    }

    pub async fn recv_msg_vectored<T: IoVectoredBufMut, C: IoBufMut>(
        &self,
        buffer: T,
        control: C,
        flags: RecvFlags,
    ) -> BufResult<(usize, usize, Option<SockAddr>, ReturnFlags), (T, C)> {
        let fd = self.to_shared_fd();
        let op = RecvMsg::new(fd, buffer, control, flags);
        let (res, extra) = compio_runtime::submit(op).with_extra().await;
        extra.update_socket_state(&*self.socket);
        let res = res.into_inner().map_addr();
        unsafe { res.map_vec_advanced() }
    }

    pub async fn recv_msg_managed<C: IoBufMut>(
        &self,
        len: usize,
        control: C,
        flags: RecvFlags,
    ) -> io::Result<Option<(BufferRef, C, Option<SockAddr>, ReturnFlags)>> {
        let fd = self.to_shared_fd();
        let (inner, extra) = Runtime::with_current(|rt| {
            let buffer_pool = rt.current_buffer_pool()?;
            let op = RecvMsgManaged::new(fd, &buffer_pool, len, control, flags)?;
            io::Result::Ok(rt.submit(op).with_extra())
        })?
        .await;
        extra.update_socket_state(&*self.socket);
        let (len, op) = buf_try!(@try inner);
        // Kernel returns 0 for the operation, drop the buffer and return
        // Ok(None)
        if len == 0 {
            return Ok(None);
        }
        let Some(((mut buf, mut control), addr, control_len, flags)) = op.take_buffer() else {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                format!("Read {len} bytes, but no buffer was selected by kernel"),
            ));
        };
        unsafe { buf.advance_to(len) };
        unsafe { control.advance_to(control_len) };
        Ok(Some((buf, control, addr, flags)))
    }

    /// Receive messages as a stream, up to `max_batch` at once into a
    /// user-space pool. Messages received but not yet yielded are dropped
    /// with the stream, so stream sockets keep `max_batch` at 1.
    pub fn recv_msg_multi(
        &self,
        control_len: usize,
        flags: RecvFlags,
        max_batch: usize,
    ) -> impl Stream<Item = io::Result<RecvMsgMultiResult>> {
        let fd = self.to_shared_fd();
        // See `recv_multi`.
        let submit = {
            let fd = fd.clone();
            move || {
                let fd = fd.clone();
                SubmitMultiStream::new(move || {
                    Runtime::with_current(|rt| {
                        let buffer_pool = rt.current_buffer_pool()?;
                        let op = RecvMsgMulti::new(fd.clone(), &buffer_pool, control_len, flags)?;
                        io::Result::Ok(
                            rt.submit_multi(op)
                                .into_managed_with(buffer_pool, control_len),
                        )
                    })
                })
            }
        };
        #[cfg(windows)]
        {
            _ = max_batch;
            submit()
        }
        // A pool popped in user space receives batches when the socket is
        // ready; one in a buffer ring lets the kernel select with multishot.
        #[cfg(unix)]
        {
            let batch = move || {
                Runtime::with_current(|rt| {
                    let pool = rt.current_buffer_pool()?;
                    io::Result::Ok(
                        rt.recv_batch(fd.clone(), pool, move |fd, pool, max, ready| {
                            recv_msg_batch(fd, pool, control_len, flags, max.min(max_batch), ready)
                        }),
                    )
                })
            };
            RecvMsgMultiStream {
                batch,
                submit,
                stream: None,
            }
        }
    }

    pub async fn send_to<T: IoBuf>(
        &self,
        buffer: T,
        addr: &SockAddr,
        flags: SendFlags,
    ) -> BufResult<usize, T> {
        let fd = self.to_shared_fd();
        let op = SendTo::new(fd, buffer, addr.clone(), flags);
        compio_runtime::submit(op).await.into_inner()
    }

    pub async fn send_to_vectored<T: IoVectoredBuf>(
        &self,
        buffer: T,
        addr: &SockAddr,
        flags: SendFlags,
    ) -> BufResult<usize, T> {
        let fd = self.to_shared_fd();
        let op = SendToVectored::new(fd, buffer, addr.clone(), flags);
        compio_runtime::submit(op).await.into_inner()
    }

    pub async fn send_to_zerocopy<T: IoBuf>(
        &self,
        buffer: T,
        addr: &SockAddr,
        flags: SendFlags,
    ) -> BufResult<usize, Zerocopy<SendToZc<T, SharedFd<SocketWithState>>>> {
        let op = SendToZc::new(self.to_shared_fd(), buffer, addr.clone(), flags);
        submit_zerocopy(op).await
    }

    pub async fn send_to_zerocopy_vectored<T: IoVectoredBuf>(
        &self,
        buffer: T,
        addr: &SockAddr,
        flags: SendFlags,
    ) -> BufResult<usize, Zerocopy<SendToVectoredZc<T, SharedFd<SocketWithState>>>> {
        let op = SendToVectoredZc::new(self.to_shared_fd(), buffer, addr.clone(), flags);
        submit_zerocopy(op).await
    }

    pub async fn send_msg<T: IoBuf, C: IoBuf>(
        &self,
        buffer: T,
        control: C,
        addr: Option<&SockAddr>,
        flags: SendFlags,
    ) -> BufResult<usize, (T, C)> {
        self.send_msg_vectored([buffer], control, addr, flags)
            .await
            .map_buffer(|([buffer], control)| (buffer, control))
    }

    pub async fn send_msg_vectored<T: IoVectoredBuf, C: IoBuf>(
        &self,
        buffer: T,
        control: C,
        addr: Option<&SockAddr>,
        flags: SendFlags,
    ) -> BufResult<usize, (T, C)> {
        let fd = self.to_shared_fd();
        let op = SendMsg::new(fd, buffer, control, addr.cloned(), flags);
        compio_runtime::submit(op).await.into_inner()
    }

    pub async fn send_msg_zerocopy<T: IoBuf, C: IoBuf>(
        &self,
        buffer: T,
        control: C,
        addr: Option<&SockAddr>,
        flags: SendFlags,
    ) -> BufResult<usize, Extract<Zerocopy<SendMsgZc<[T; 1], C, SharedFd<SocketWithState>>>, T, C>>
    {
        let BufResult(res, fut) = self
            .send_msg_zerocopy_vectored([buffer], control, addr, flags)
            .await;

        BufResult(res, Extract::new(fut))
    }

    pub async fn send_msg_zerocopy_vectored<T: IoVectoredBuf, C: IoBuf>(
        &self,
        buffer: T,
        control: C,
        addr: Option<&SockAddr>,
        flags: SendFlags,
    ) -> BufResult<usize, Zerocopy<SendMsgZc<T, C, SharedFd<SocketWithState>>>> {
        let fd = self.to_shared_fd();
        let op = SendMsgZc::new(fd, buffer, control, addr.cloned(), flags);
        submit_zerocopy(op).await
    }

    #[cfg(unix)]
    pub unsafe fn get_socket_option<T: Copy>(&self, level: i32, name: i32) -> io::Result<T> {
        let mut value: MaybeUninit<T> = MaybeUninit::uninit();
        let mut len = size_of::<T>() as libc::socklen_t;
        syscall!(libc::getsockopt(
            self.socket.as_raw_fd(),
            level,
            name,
            value.as_mut_ptr() as _,
            &mut len
        ))
        .map(|_| {
            debug_assert_eq!(len as usize, size_of::<T>());
            // SAFETY: The value is initialized by `getsockopt`.
            unsafe { value.assume_init() }
        })
    }

    #[cfg(windows)]
    pub unsafe fn get_socket_option<T: Copy>(&self, level: i32, name: i32) -> io::Result<T> {
        let mut value: MaybeUninit<T> = MaybeUninit::uninit();
        let mut len = size_of::<T>() as i32;
        syscall!(
            SOCKET,
            windows_sys::Win32::Networking::WinSock::getsockopt(
                self.socket.as_raw_fd() as _,
                level,
                name,
                value.as_mut_ptr() as _,
                &mut len
            )
        )
        .map(|_| {
            debug_assert_eq!(len as usize, size_of::<T>());
            // SAFETY: The value is initialized by `getsockopt`.
            unsafe { value.assume_init() }
        })
    }

    #[cfg(unix)]
    pub unsafe fn set_socket_option<T: Copy>(
        &self,
        level: i32,
        name: i32,
        value: &T,
    ) -> io::Result<()> {
        syscall!(libc::setsockopt(
            self.socket.as_raw_fd(),
            level,
            name,
            value as *const _ as _,
            std::mem::size_of::<T>() as _
        ))
        .map(|_| ())
    }

    #[cfg(windows)]
    pub unsafe fn set_socket_option<T: Copy>(
        &self,
        level: i32,
        name: i32,
        value: &T,
    ) -> io::Result<()> {
        syscall!(
            SOCKET,
            windows_sys::Win32::Networking::WinSock::setsockopt(
                self.socket.as_raw_fd() as _,
                level,
                name,
                value as *const _ as _,
                std::mem::size_of::<T>() as _
            )
        )
        .map(|_| ())
    }
}

impl AsRawFd for Socket {
    fn as_raw_fd(&self) -> RawFd {
        self.socket.as_raw_fd()
    }
}

impl AsFd for Socket {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.socket.as_fd()
    }
}

#[cfg(unix)]
impl std::os::fd::FromRawFd for SocketWithState {
    unsafe fn from_raw_fd(fd: RawFd) -> Self {
        Self::new(unsafe { std::os::fd::FromRawFd::from_raw_fd(fd) })
    }
}

#[cfg(windows)]
impl std::os::windows::io::FromRawSocket for SocketWithState {
    unsafe fn from_raw_socket(sock: std::os::windows::io::RawSocket) -> Self {
        Self::new(unsafe { std::os::windows::io::FromRawSocket::from_raw_socket(sock) })
    }
}

#[cfg(unix)]
impl std::os::fd::FromRawFd for Socket {
    unsafe fn from_raw_fd(fd: RawFd) -> Self {
        Self {
            socket: unsafe { std::os::fd::FromRawFd::from_raw_fd(fd) },
        }
    }
}

impl compio_driver::ToSharedFd<SocketWithState> for Socket {
    fn to_shared_fd(&self) -> compio_driver::SharedFd<SocketWithState> {
        self.socket.to_shared_fd()
    }
}

#[cfg(windows)]
impl std::os::windows::io::FromRawSocket for Socket {
    unsafe fn from_raw_socket(sock: std::os::windows::io::RawSocket) -> Self {
        Self {
            socket: unsafe { std::os::windows::io::FromRawSocket::from_raw_socket(sock) },
        }
    }
}

#[cfg(windows)]
impl std::os::windows::io::AsSocket for Socket {
    fn as_socket(&self) -> std::os::windows::io::BorrowedSocket<'_> {
        self.socket.as_socket()
    }
}

#[cfg(windows)]
impl std::os::windows::io::AsRawSocket for Socket {
    fn as_raw_socket(&self) -> std::os::windows::io::RawSocket {
        self.socket.as_raw_socket()
    }
}

pub struct Zerocopy<T: OpCode> {
    stream: Option<SubmitMulti<T>>,
}

impl<T: OpCode + IntoInner + 'static> Zerocopy<T> {
    pub(crate) fn new(stream: SubmitMulti<T>) -> Self {
        Self {
            stream: Some(stream),
        }
    }
}

impl<T: OpCode + IntoInner + 'static> Future for Zerocopy<T> {
    type Output = T::Inner;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();

        let stream = this.stream.as_mut().expect("stream should be Some");

        let _ = futures_util::ready!(stream.poll_next_unpin(cx));

        let stream = this.stream.take().expect("stream should be Some");

        Poll::Ready(
            stream
                .try_take()
                .map_err(|_| ())
                .expect("Cannot retrieve buffer")
                .into_inner(),
        )
    }
}

pin_project! {
    pub struct Extract<F, T, C>
    where
        F: Future<Output = ([T; 1], C)>,
        T: IoBuf,
        C: IoBuf,
    {
        #[pin]
        future: F,
    }
}

impl<F, T, C> Extract<F, T, C>
where
    F: Future<Output = ([T; 1], C)>,
    T: IoBuf,
    C: IoBuf,
{
    pub(crate) fn new(future: F) -> Self {
        Self { future }
    }
}

impl<F, T, C> Future for Extract<F, T, C>
where
    F: Future<Output = ([T; 1], C)>,
    T: IoBuf,
    C: IoBuf,
{
    type Output = (T, C);

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.project();

        match this.future.poll(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(([buf], control)) => Poll::Ready((buf, control)),
        }
    }
}

async fn submit_zerocopy<T: OpCode + IntoInner + 'static>(op: T) -> BufResult<usize, Zerocopy<T>> {
    let mut stream = compio_runtime::submit_multi(op);
    let res = stream
        .next()
        .await
        .expect("SubmitMulti should yield at least one item")
        .0;

    let fut = Zerocopy::new(stream);

    BufResult(res, fut)
}

/// The receive stream of [`Socket::recv_msg_multi`] on Unix: batches into a
/// user-space pool, or multishot into a buffer ring once the pool reports it
/// cannot be popped.
#[cfg(unix)]
struct RecvMsgMultiStream<FA, A, FB, B> {
    batch: FA,
    submit: FB,
    stream: Option<Pin<Box<futures_util::future::Either<A, B>>>>,
}

#[cfg(unix)]
impl<FA, A, FB, B> Stream for RecvMsgMultiStream<FA, A, FB, B>
where
    FA: FnMut() -> io::Result<A> + Unpin,
    FB: FnMut() -> B + Unpin,
    A: Stream<Item = io::Result<RecvMsgMultiResult>>,
    B: Stream<Item = io::Result<RecvMsgMultiResult>>,
{
    type Item = io::Result<RecvMsgMultiResult>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        use futures_util::future::Either;

        let this = self.get_mut();
        loop {
            let current = match &mut this.stream {
                Some(stream) => stream,
                None => match (this.batch)() {
                    Ok(stream) => this.stream.insert(Box::pin(Either::Left(stream))),
                    Err(e) => return Poll::Ready(Some(Err(e))),
                },
            };
            let item = std::task::ready!(current.as_mut().poll_next(cx));
            if let Some(Err(e)) = &item
                && e.kind() == io::ErrorKind::Unsupported
                && matches!(current.as_ref().get_ref(), Either::Left(_))
            {
                *current = Box::pin(Either::Right((this.submit)()));
                continue;
            }
            return Poll::Ready(item);
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.stream
            .as_ref()
            .map_or((0, None), |stream| stream.size_hint())
    }
}
