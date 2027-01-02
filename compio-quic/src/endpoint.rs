use std::{
    collections::VecDeque,
    fmt::Debug,
    future::{Future, poll_fn},
    io,
    net::{SocketAddr, SocketAddrV6},
    ops::Deref,
    pin::pin,
    sync::{Arc, atomic::Ordering},
    task::{Poll, Waker},
};

use compio_buf::{BufResult, bytes::Bytes};
use compio_log::{Instrument, error};
#[cfg(rustls)]
use compio_net::ToSocketAddrsAsync;
use compio_net::UdpSocket;
use compio_runtime::SpawnMeta;
use flume::{Receiver, Sender, unbounded};
use futures_util::{StreamExt, future::LocalBoxFuture};
use quinn_proto::{
    ClientConfig, ConnectError, ConnectionError, ConnectionHandle, DatagramEvent, EndpointConfig,
    EndpointEvent, ServerConfig, Transmit, VarInt,
};
use rustc_hash::FxHashMap as HashMap;

use crate::{
    Connecting, ConnectionEvent, Incoming, RecvMeta, Socket, SocketHandle,
    sync::{atomic::AtomicUsize, event::Event, mutex_blocking::Mutex, shared::Shared},
};

// Beyond this, responses are dropped like lost packets, as quinn does.
const MAX_RESPONSES: usize = 64;

#[derive(Debug)]
struct EndpointState {
    endpoint: quinn_proto::Endpoint,
    ipv6: bool,
    // Bumped by `rebind`; the driver compares it to pick up the new socket.
    socket_generation: usize,
    stopping: bool,
    driver_exited: bool,
    connections: HashMap<ConnectionHandle, Sender<ConnectionEvent>>,
    close: Option<(VarInt, Bytes)>,
    incoming: VecDeque<quinn_proto::Incoming>,
    on_incoming: Event,
    // Sent from the socket the request arrived on, or the current one if
    // `None`.
    responses: VecDeque<(Vec<u8>, Transmit, Option<Shared<Socket>>)>,
    driver_waker: Option<Waker>,
    stats: EndpointStats,
}

/// Statistics on [Endpoint] activity
#[non_exhaustive]
#[derive(Debug, Default, Copy, Clone)]
pub struct EndpointStats {
    /// Cumulative number of Quic handshakes accepted by this [Endpoint]
    pub accepted_handshakes: u64,
    /// Cumulative number of Quic handshakes sent from this [Endpoint]
    pub outgoing_handshakes: u64,
    /// Cumulative number of Quic handshakes refused on this [Endpoint]
    pub refused_handshakes: u64,
    /// Cumulative number of Quic handshakes ignored on this [Endpoint]
    pub ignored_handshakes: u64,
}

impl EndpointState {
    /// Returns whether any datagram belonged to a known connection.
    ///
    /// `via` is the socket the data arrived on if it is not the current one,
    /// so that responses leave from the address the peer sent to.
    fn handle_data(&mut self, meta: RecvMeta, buf: &[u8], via: Option<&Shared<Socket>>) -> bool {
        // Empty UDP datagrams are not valid QUIC packets. Calling
        // `chunks(0)` would panic with "chunk size must be non-zero".
        if meta.len == 0 {
            return false;
        }
        let mut received_connection_packet = false;
        let now = crate::now();
        for data in buf[..meta.len]
            .chunks(meta.stride.min(meta.len))
            .map(Into::into)
        {
            let mut resp_buf = Vec::new();
            match self.endpoint.handle(
                now,
                meta.remote,
                meta.local_ip,
                meta.ecn,
                data,
                &mut resp_buf,
            ) {
                Some(DatagramEvent::NewConnection(incoming)) => {
                    if self.close.is_none() {
                        self.incoming.push_back(incoming);
                    } else {
                        let transmit = self.endpoint.refuse(incoming, &mut resp_buf);
                        self.respond_via(resp_buf, transmit, via);
                    }
                }
                Some(DatagramEvent::ConnectionEvent(ch, event)) => {
                    received_connection_packet = true;
                    let _ = self
                        .connections
                        .get(&ch)
                        .unwrap()
                        .send(ConnectionEvent::Proto(event));
                }
                Some(DatagramEvent::Response(transmit)) => {
                    self.respond_via(resp_buf, transmit, via)
                }
                None => {}
            }
        }
        received_connection_packet
    }

    fn respond(&mut self, buf: Vec<u8>, transmit: Transmit) {
        self.respond_via(buf, transmit, None);
    }

    fn respond_via(&mut self, buf: Vec<u8>, transmit: Transmit, via: Option<&Shared<Socket>>) {
        // The driver only exits with handles left after a fatal socket error.
        if !self.driver_exited && self.responses.len() < MAX_RESPONSES {
            self.responses.push_back((buf, transmit, via.cloned()));
            self.wake_driver();
        }
    }

    fn refuse(&mut self, incoming: quinn_proto::Incoming) {
        self.stats.refused_handshakes += 1;
        let mut resp_buf = Vec::new();
        let transmit = self.endpoint.refuse(incoming, &mut resp_buf);
        self.respond(resp_buf, transmit);
    }

    fn wake_driver(&mut self) {
        if let Some(waker) = self.driver_waker.take() {
            waker.wake();
        }
    }

    fn handle_event(&mut self, ch: ConnectionHandle, event: EndpointEvent) {
        if event.is_drained() {
            self.connections.remove(&ch);
        }
        if let Some(event) = self.endpoint.handle_event(ch, event) {
            let _ = self
                .connections
                .get(&ch)
                .unwrap()
                .send(ConnectionEvent::Proto(event));
        }
    }

    fn is_idle(&self) -> bool {
        self.connections.is_empty()
    }

    #[track_caller]
    fn new_connection(
        &mut self,
        handle: ConnectionHandle,
        conn: quinn_proto::Connection,
        socket: SocketHandle,
        events_tx: Sender<(ConnectionHandle, EndpointEvent)>,
    ) -> Connecting {
        let (tx, rx) = unbounded();
        if let Some((error_code, reason)) = &self.close {
            tx.send(ConnectionEvent::Close(*error_code, reason.clone()))
                .unwrap();
        }
        // Closing the channel right away ends the connection before it can
        // send a handshake that no driver would see answered.
        if !self.driver_exited {
            self.connections.insert(handle, tx);
        }
        Connecting::new(handle, conn, socket, events_tx, rx)
    }
}

impl Drop for EndpointState {
    fn drop(&mut self) {
        for incoming in self.incoming.drain(..) {
            self.endpoint.ignore(incoming);
        }
    }
}

type ChannelPair<T> = (Sender<T>, Receiver<T>);

#[derive(Debug)]
pub(crate) struct EndpointInner {
    state: Mutex<EndpointState>,
    socket: SocketHandle,
    max_udp_payload_size: usize,
    events: ChannelPair<(ConnectionHandle, EndpointEvent)>,
    // Live `EndpointRef`s; the driver holds a bare `Shared` and is not counted.
    ref_count: AtomicUsize,
}

impl EndpointInner {
    fn new(
        socket: UdpSocket,
        config: EndpointConfig,
        server_config: Option<ServerConfig>,
    ) -> io::Result<Self> {
        let socket = Socket::new(socket)?;
        let ipv6 = socket.local_addr()?.is_ipv6();
        let allow_mtud = !socket.may_fragment();
        let endpoint = quinn_proto::Endpoint::new(
            Arc::new(config),
            server_config.map(Arc::new),
            allow_mtud,
            None,
        );
        let max_udp_payload_size =
            endpoint.config().get_max_udp_payload_size().min(64 * 1024) as usize;

        Ok(Self {
            state: Mutex::new(EndpointState {
                endpoint,
                ipv6,
                socket_generation: 0,
                stopping: false,
                driver_exited: false,
                connections: HashMap::default(),
                close: None,
                incoming: VecDeque::new(),
                on_incoming: Event::new(),
                responses: VecDeque::new(),
                driver_waker: None,
                stats: EndpointStats::default(),
            }),
            socket: SocketHandle::new(socket),
            max_udp_payload_size,
            events: unbounded(),
            ref_count: AtomicUsize::new(1),
        })
    }

    #[track_caller]
    fn connect(
        &self,
        remote: SocketAddr,
        server_name: &str,
        config: ClientConfig,
    ) -> Result<Connecting, ConnectError> {
        let mut state = self.state.lock();

        if state.stopping || state.driver_exited {
            return Err(ConnectError::EndpointStopping);
        }
        if remote.is_ipv6() && !state.ipv6 {
            return Err(ConnectError::InvalidRemoteAddress(remote));
        }
        let remote = if state.ipv6 {
            SocketAddr::V6(match remote {
                SocketAddr::V4(addr) => {
                    SocketAddrV6::new(addr.ip().to_ipv6_mapped(), addr.port(), 0, 0)
                }
                SocketAddr::V6(addr) => addr,
            })
        } else {
            remote
        };

        let (handle, conn) = state
            .endpoint
            .connect(crate::now(), config, remote, server_name)?;
        state.stats.outgoing_handshakes += 1;

        Ok(state.new_connection(handle, conn, self.socket.clone(), self.events.0.clone()))
    }

    #[track_caller]
    pub(crate) fn accept(
        &self,
        incoming: quinn_proto::Incoming,
        server_config: Option<ServerConfig>,
    ) -> Result<Connecting, ConnectionError> {
        let mut state = self.state.lock();
        let mut resp_buf = Vec::new();
        let now = crate::now();
        match state
            .endpoint
            .accept(incoming, now, &mut resp_buf, server_config.map(Arc::new))
        {
            Ok((handle, conn)) => {
                state.stats.accepted_handshakes += 1;
                Ok(state.new_connection(handle, conn, self.socket.clone(), self.events.0.clone()))
            }
            Err(err) => {
                if let Some(transmit) = err.response {
                    state.respond(resp_buf, transmit);
                }
                Err(err.cause)
            }
        }
    }

    pub(crate) fn refuse(&self, incoming: quinn_proto::Incoming) {
        self.state.lock().refuse(incoming);
    }

    #[allow(clippy::result_large_err)]
    pub(crate) fn retry(
        &self,
        incoming: quinn_proto::Incoming,
    ) -> Result<(), quinn_proto::RetryError> {
        let mut state = self.state.lock();
        let mut resp_buf = Vec::new();
        let transmit = state.endpoint.retry(incoming, &mut resp_buf)?;
        state.respond(resp_buf, transmit);
        Ok(())
    }

    pub(crate) fn ignore(&self, incoming: quinn_proto::Incoming) {
        let mut state = self.state.lock();
        state.stats.ignored_handshakes += 1;
        state.endpoint.ignore(incoming);
    }

    fn rebind(&self, socket: UdpSocket) -> io::Result<()> {
        // Configured from scratch, recomputing its GRO/GSO capacities and
        // `may_fragment`.
        let socket = Socket::new(socket)?;
        let ipv6 = socket.local_addr()?.is_ipv6();

        let mut state = self.state.lock();
        // Without a driver nothing would ever read the new socket, and a
        // stopping endpoint is already closing the current one.
        if state.driver_exited {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "endpoint driver has exited",
            ));
        }
        if state.stopping {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "endpoint is shutting down",
            ));
        }

        let previous = self.socket.current();
        // A v6-only socket cannot reach the IPv4-mapped peers of a dual-stack
        // one, and `connect` maps IPv4 remotes according to `state.ipv6`.
        let dual_stack = |s: &Socket| ipv6 && !s.only_v6();
        if ipv6 != state.ipv6 || (dual_stack(&previous) && !dual_stack(&socket)) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "new socket cannot reach every address the current one can",
            ));
        }
        if socket.may_fragment() != previous.may_fragment() {
            // `quinn_proto::Endpoint` takes `allow_mtud` only at construction
            // and has no setter, so the initial value stays in effect.
            compio_log::warn!(
                "rebound socket {} fragmentation, but MTU discovery keeps its initial setting",
                if socket.may_fragment() {
                    "allows"
                } else {
                    "forbids"
                }
            );
        }

        let previous = (previous, self.socket.replace(socket));

        // Wake the driver so it arms a recv on the new socket. It keeps
        // receiving on the old one until traffic arrives on the new one.
        state.socket_generation = state.socket_generation.wrapping_add(1);
        state.wake_driver();

        // Every live connection must also switch paths and probe the new path
        // right away, rather than waiting for the next application write.
        for connection in state.connections.values() {
            let _ = connection.send(ConnectionEvent::Rebind);
        }
        drop(state);
        // Released outside the lock; the driver and in-flight sends may still
        // hold the old socket.
        drop(previous);
        Ok(())
    }

    fn recv_buffer_size(&self, socket: &Socket) -> usize {
        self.max_udp_payload_size * socket.max_gro_segments()
    }

    async fn run(&self) -> io::Result<()> {
        // Same as quinn.
        const IO_LOOP_BOUND: usize = 160;

        async fn recv_on(
            socket: Shared<Socket>,
            buffer: Vec<u8>,
        ) -> BufResult<Option<RecvMeta>, Vec<u8>> {
            socket.recv(buffer).await
        }

        // Runs however the driver ends, including when its task is dropped.
        struct ExitGuard<'a>(&'a EndpointInner);

        impl Drop for ExitGuard<'_> {
            fn drop(&mut self) {
                let mut state = self.0.state.lock();
                state.driver_exited = true;
                state.connections.clear();
                state.on_incoming.notify(usize::MAX);
            }
        }

        let _exit = ExitGuard(self);

        let closing =
            |state: &EndpointState| self.ref_count.load(Ordering::Relaxed) == 0 && state.is_idle();
        // Read together under the state lock, which `rebind` holds while
        // replacing the socket.
        let (mut socket_generation, mut socket) = {
            let state = self.state.lock();
            (state.socket_generation, Shared::new(self.socket.current()))
        };
        let mut recv = pin!(Some(recv_on(
            socket.clone(),
            Vec::with_capacity(self.recv_buffer_size(&socket)),
        )));
        // As in quinn, the socket replaced by the latest `rebind` still
        // receives until a connection packet arrives on the new one, so
        // datagrams already on their way to the old address are not lost.
        let mut prev_recv = pin!(None);
        let mut prev_socket: Option<Shared<Socket>> = None;
        let mut events = self.events.1.stream();
        let mut responding = Vec::<LocalBoxFuture<'static, ()>>::new();

        poll_fn(|cx| {
            // Events first, so datagrams see up-to-date connection state.
            let mut handled = 0;
            let closing_now = {
                let mut state = self.state.lock();
                if state.socket_generation != socket_generation {
                    socket_generation = state.socket_generation;
                    // The current recv becomes the previous one, dropping the
                    // socket from any rebind before it.
                    std::mem::swap(&mut recv, &mut prev_recv);
                    let new_socket = Shared::new(self.socket.current());
                    prev_socket = Some(std::mem::replace(&mut socket, new_socket));
                    let buf = Vec::with_capacity(self.recv_buffer_size(&socket));
                    recv.set(Some(recv_on(socket.clone(), buf)));
                }
                while handled < IO_LOOP_BOUND
                    && let Poll::Ready(Some((ch, event))) = events.poll_next_unpin(cx)
                {
                    state.handle_event(ch, event);
                    handled += 1;
                }
                closing(&state)
            };
            let mut keep_going = handled == IO_LOOP_BOUND;

            // Errors on the old socket only end its use, as in quinn.
            while !closing_now
                && let Some(prev) = &prev_socket
                && let Some(fut) = prev_recv.as_mut().as_pin_mut()
                && let Poll::Ready(BufResult(res, buf)) = fut.poll(cx)
            {
                match res {
                    Ok(Some(meta)) => {
                        self.state.lock().handle_data(meta, &buf, Some(prev));
                    }
                    Ok(None) => {}
                    Err(e) if e.kind() == io::ErrorKind::ConnectionReset => {}
                    Err(_) => {
                        prev_recv.set(None);
                        prev_socket = None;
                        break;
                    }
                }
                prev_recv.set(Some(recv_on(prev.clone(), buf)));
            }

            // Drain fully, or the socket may overflow while others run.
            while !closing_now
                && let Poll::Ready(BufResult(res, buf)) =
                    recv.as_mut().as_pin_mut().expect("always armed").poll(cx)
            {
                match res {
                    Ok(Some(meta)) => {
                        if self.state.lock().handle_data(meta, &buf, None) && prev_socket.is_some()
                        {
                            // Traffic arrived on the new socket, so the old
                            // one is no longer needed.
                            prev_recv.set(None);
                            prev_socket = None;
                        }
                    }
                    Ok(None) => {}
                    Err(e) if e.kind() == io::ErrorKind::ConnectionReset => {}
                    Err(e) => return Poll::Ready(Err(e)),
                }
                recv.set(Some(recv_on(socket.clone(), buf)));
            }

            {
                let mut state = self.state.lock();
                while responding.len() < MAX_RESPONSES
                    && let Some((buf, transmit, via)) = state.responses.pop_front()
                {
                    let socket = via.unwrap_or_else(|| socket.clone());
                    responding.push(Box::pin(async move {
                        socket.send(buf, &transmit).await;
                    }));
                }
            }
            responding.retain_mut(|send| send.as_mut().poll(cx).is_pending());

            let mut state = self.state.lock();
            if !state.incoming.is_empty() {
                state.on_incoming.notify(usize::MAX);
            }
            if closing(&state) && state.responses.is_empty() && responding.is_empty() {
                return Poll::Ready(Ok(()));
            }
            // Responses queued since the loop above may have found no waker.
            keep_going |= !state.responses.is_empty() && responding.len() < MAX_RESPONSES;
            // So may a `rebind` since the generation check above.
            keep_going |= state.socket_generation != socket_generation;
            if keep_going {
                cx.waker().wake_by_ref();
            } else {
                state.driver_waker = Some(cx.waker().clone());
            }
            Poll::Pending
        })
        .await
    }
}

#[derive(Debug)]
pub(crate) struct EndpointRef(Shared<EndpointInner>);

impl EndpointRef {
    async fn shutdown(self) -> io::Result<()> {
        self.state.lock().stopping = true;
        let socket = self.socket.clone();
        drop(self);
        socket.close().await
    }
}

impl Clone for EndpointRef {
    fn clone(&self) -> Self {
        self.ref_count.fetch_add(1, Ordering::Relaxed);
        Self(self.0.clone())
    }
}

impl Drop for EndpointRef {
    fn drop(&mut self) {
        if self.ref_count.fetch_sub(1, Ordering::Relaxed) == 1 {
            self.state.lock().wake_driver();
        }
    }
}

impl Deref for EndpointRef {
    type Target = EndpointInner;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// The metadata of an endpoint's worker task, captured on behalf of whoever
/// creates the endpoint.
///
/// `#[track_caller]` carries that caller through the constructors, which are
/// plain `fn`s returning a future for the purpose: it does not propagate
/// through an `async fn`.
#[track_caller]
pub(crate) fn worker_meta() -> SpawnMeta {
    SpawnMeta::capture().named("quic::endpoint")
}

/// A QUIC endpoint.
#[derive(Debug, Clone)]
pub struct Endpoint {
    inner: EndpointRef,
    /// The client configuration used by `connect`
    pub default_client_config: Option<ClientConfig>,
}

impl Endpoint {
    /// Create a QUIC endpoint.
    #[track_caller]
    pub fn new(
        socket: UdpSocket,
        config: EndpointConfig,
        server_config: Option<ServerConfig>,
        default_client_config: Option<ClientConfig>,
    ) -> io::Result<Self> {
        Self::new_at(
            socket,
            config,
            server_config,
            default_client_config,
            worker_meta(),
        )
    }

    pub(crate) fn new_at(
        socket: UdpSocket,
        config: EndpointConfig,
        server_config: Option<ServerConfig>,
        default_client_config: Option<ClientConfig>,
        meta: SpawnMeta,
    ) -> io::Result<Self> {
        let inner = Shared::new(EndpointInner::new(socket, config, server_config)?);
        // Named, as compio rather than user code spawns it; see `worker_meta`.
        compio_runtime::spawn_at(
            {
                let inner = inner.clone();
                async move {
                    if let Err(e) = inner.run().await {
                        error!("I/O error: {:?}", e);
                    }
                }
                .in_current_span()
            },
            meta,
        )
        .detach();
        Ok(Self {
            inner: EndpointRef(inner),
            default_client_config,
        })
    }

    /// Helper to construct an endpoint for use with outgoing connections only.
    ///
    /// Note that `addr` is the *local* address to bind to, which should usually
    /// be a wildcard address like `0.0.0.0:0` or `[::]:0`, which allow
    /// communication with any reachable IPv4 or IPv6 address respectively
    /// from an OS-assigned port.
    ///
    /// If an IPv6 address is provided, the socket may dual-stack depending on
    /// the platform, so as to allow communication with both IPv4 and IPv6
    /// addresses. As such, calling this method with the address `[::]:0` is a
    /// reasonable default to maximize the ability to connect to other
    /// address.
    ///
    /// IPv4 client is never dual-stack.
    #[cfg(rustls)]
    #[track_caller]
    pub fn client(addr: impl ToSocketAddrsAsync) -> impl Future<Output = io::Result<Endpoint>> {
        Self::client_at(addr, worker_meta())
    }

    #[cfg(rustls)]
    pub(crate) async fn client_at(
        addr: impl ToSocketAddrsAsync,
        meta: SpawnMeta,
    ) -> io::Result<Endpoint> {
        // TODO: try to enable dual-stack on all platforms, notably Windows
        let socket = UdpSocket::bind(addr).await?;
        Self::new_at(socket, EndpointConfig::default(), None, None, meta)
    }

    /// Helper to construct an endpoint for use with both incoming and outgoing
    /// connections
    ///
    /// Platform defaults for dual-stack sockets vary. For example, any socket
    /// bound to a wildcard IPv6 address on Windows will not by default be
    /// able to communicate with IPv4 addresses. Portable applications
    /// should bind an address that matches the family they wish to
    /// communicate within.
    #[cfg(rustls)]
    #[track_caller]
    pub fn server(
        addr: impl ToSocketAddrsAsync,
        config: ServerConfig,
    ) -> impl Future<Output = io::Result<Self>> {
        Self::server_at(addr, config, worker_meta())
    }

    #[cfg(rustls)]
    pub(crate) async fn server_at(
        addr: impl ToSocketAddrsAsync,
        config: ServerConfig,
        meta: SpawnMeta,
    ) -> io::Result<Self> {
        let socket = UdpSocket::bind(addr).await?;
        Self::new_at(socket, EndpointConfig::default(), Some(config), None, meta)
    }

    /// Returns relevant stats from this Endpoint
    pub fn stats(&self) -> EndpointStats {
        self.inner.state.lock().stats
    }

    /// Connect to a remote endpoint.
    #[track_caller]
    pub fn connect(
        &self,
        remote: SocketAddr,
        server_name: &str,
        config: Option<ClientConfig>,
    ) -> Result<Connecting, ConnectError> {
        let config = config
            .or_else(|| self.default_client_config.clone())
            .ok_or(ConnectError::NoDefaultClientConfig)?;

        self.inner.connect(remote, server_name, config)
    }

    /// Wait for the next incoming connection attempt from a client.
    ///
    /// Yields [`Incoming`]s, or `None` if the endpoint is
    /// [`close`](Self::close)d or its driver has exited. [`Incoming`] can be
    /// `await`ed to obtain the final [`Connection`](crate::Connection), or used
    /// to e.g. filter connection attempts or force address validation, or
    /// converted into an intermediate `Connecting` future which can be used to
    /// e.g. send 0.5-RTT data.
    pub async fn wait_incoming(&self) -> Option<Incoming> {
        let incoming = loop {
            let listener = {
                let mut state = self.inner.state.lock();
                if state.close.is_some() || state.driver_exited {
                    break None;
                }
                if let Some(incoming) = state.incoming.pop_front() {
                    break Some(incoming);
                }
                state.on_incoming.listen()
            };
            listener.await;
        };
        incoming.map(|incoming| Incoming::new(incoming, self.inner.clone()))
    }

    /// Replace the server configuration, affecting new incoming connections
    /// only.
    ///
    /// Useful for e.g. refreshing TLS certificates without disrupting existing
    /// connections.
    pub fn set_server_config(&self, server_config: Option<ServerConfig>) {
        self.inner
            .state
            .lock()
            .endpoint
            .set_server_config(server_config.map(Arc::new))
    }

    /// Switch the endpoint, and every connection on it, to `socket`.
    ///
    /// Each connection moves to a fresh connection ID if the peer issued one,
    /// and probes the new path right away. The peer validates the new path
    /// (PATH_CHALLENGE/PATH_RESPONSE, [RFC 9000 §9]). As in quinn, the old
    /// socket keeps receiving until a packet for a connection arrives on the
    /// new one, or the next rebind, so datagrams already sent to the old
    /// address are not lost. It is closed after that, once in-flight sends on
    /// it finish.
    ///
    /// Rebinding is meant for clients, e.g. after a network change. Some
    /// connections may not survive it:
    /// - RFC 9000 only lets clients migrate. A rebound server keeps its
    ///   connections only while its peers can still reach it at the address
    ///   they know; otherwise they time out.
    /// - A server that sent the `disable_active_migration` transport parameter
    ///   drops packets from the new address, so the connection is lost.
    /// - Pending incoming connections and connections to peers that are
    ///   unreachable from the new address are lost.
    ///
    /// # Errors
    ///
    /// On error, the endpoint keeps its old socket. Returns an error of kind
    /// - [`io::ErrorKind::InvalidInput`] if `socket` cannot reach every address
    ///   the current socket can: its address family differs, or the current
    ///   socket is dual-stack and `socket` is IPv6-only;
    /// - [`io::ErrorKind::NotConnected`] if the endpoint is shutting down or
    ///   its driver has exited after a fatal socket error;
    /// - any error from configuring `socket` for QUIC.
    ///
    /// [RFC 9000 §9]: https://www.rfc-editor.org/rfc/rfc9000#section-9
    pub fn rebind(&self, socket: UdpSocket) -> io::Result<()> {
        self.inner.rebind(socket)
    }

    /// Get the local `SocketAddr` the underlying socket is bound to.
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.inner.socket.local_addr()
    }

    /// Get the number of connections that are currently open.
    pub fn open_connections(&self) -> usize {
        self.inner.state.lock().endpoint.open_connections()
    }

    /// Close all of this endpoint's connections immediately and cease accepting
    /// new connections.
    ///
    /// Incoming connection attempts that have not yet been returned by
    /// [`wait_incoming()`] are refused.
    ///
    /// See [`Connection::close()`] for details.
    ///
    /// [`wait_incoming()`]: Endpoint::wait_incoming
    /// [`Connection::close()`]: crate::Connection::close
    pub fn close(&self, error_code: VarInt, reason: &[u8]) {
        let reason = Bytes::copy_from_slice(reason);
        let mut state = self.inner.state.lock();
        if state.close.is_some() {
            return;
        }
        state.close = Some((error_code, reason.clone()));
        for conn in state.connections.values() {
            let _ = conn.send(ConnectionEvent::Close(error_code, reason.clone()));
        }
        while let Some(incoming) = state.incoming.pop_front() {
            state.refuse(incoming);
        }
        state.on_incoming.notify(usize::MAX);
    }

    /// Gracefully shutdown the endpoint.
    ///
    /// Wait for all connections on the endpoint to be cleanly shut down and
    /// close the underlying socket. This will wait for all clones of the
    /// endpoint to be dropped and all connections to be drained before
    /// closing the socket.
    ///
    /// Waiting for this condition before exiting ensures that a good-faith
    /// effort is made to notify peers of recent connection closes, whereas
    /// exiting immediately could force them to wait out the idle timeout
    /// period.
    ///
    /// Does not proactively close existing connections. Consider calling
    /// [`close()`] if that is desired.
    ///
    /// [`close()`]: Endpoint::close
    pub async fn shutdown(self) -> io::Result<()> {
        self.inner.shutdown().await
    }
}
