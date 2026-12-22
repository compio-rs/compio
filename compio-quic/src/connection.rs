use std::{
    collections::VecDeque,
    fmt::Debug,
    net::{IpAddr, SocketAddr},
    ops::Deref,
    pin::Pin,
    sync::atomic::Ordering,
    task::{Context, Poll, Waker},
    time::{Duration, Instant},
};

use compio_buf::bytes::Bytes;
use compio_log::Instrument;
use compio_runtime::{
    JoinHandle, SpawnMeta,
    time::{Sleep, sleep_until},
};
use flume::{Receiver, Sender};
use futures_util::{
    StreamExt,
    future::{self, LocalBoxFuture},
};
#[cfg(rustls)]
use quinn_proto::crypto::rustls::HandshakeData;
use quinn_proto::{
    ConnectionHandle, ConnectionStats, Dir, EndpointEvent, Side, StreamEvent, StreamId,
    TransportError, TransportErrorCode, VarInt, congestion::Controller,
};
use rustc_hash::FxHashMap as HashMap;
use thiserror::Error;

use crate::{
    RecvStream, SendStream, Socket, SocketHandle,
    sync::{
        atomic::AtomicUsize,
        event::Event,
        mutex_blocking::{Mutex, MutexGuard},
        shared::Shared,
    },
};

#[derive(Debug)]
pub(crate) enum ConnectionEvent {
    Close(VarInt, Bytes),
    Proto(quinn_proto::ConnectionEvent),
    /// Switch to the endpoint's new socket and probe the new local path.
    Rebind,
}

#[derive(Debug)]
pub(crate) struct ConnectionState {
    pub(crate) conn: quinn_proto::Connection,
    pub(crate) error: Option<ConnectionError>,
    connected: bool,
    worker: Option<JoinHandle<()>>,
    /// The worker has finished: the connection is drained.
    drained: bool,
    /// Wakes the `closed()` calls waiting for the connection to drain. A
    /// dropped `closed()` drops its listener, so it leaves nothing behind.
    on_drained: Event,
    driver_waker: Option<Waker>,
    on_connected: Option<Waker>,
    on_handshake_data: Option<Waker>,
    datagram_received: VecDeque<Waker>,
    datagrams_unblocked: VecDeque<Waker>,
    stream_opened: [VecDeque<Waker>; 2],
    stream_available: [VecDeque<Waker>; 2],
    pub(crate) writable: HashMap<StreamId, Waker>,
    pub(crate) readable: HashMap<StreamId, Waker>,
    pub(crate) stopped: HashMap<StreamId, Waker>,
}

impl ConnectionState {
    fn terminate(&mut self, reason: ConnectionError) {
        self.error = Some(reason);
        self.connected = false;

        if let Some(waker) = self.on_handshake_data.take() {
            waker.wake()
        }
        if let Some(waker) = self.on_connected.take() {
            waker.wake()
        }
        self.datagram_received.drain(..).for_each(Waker::wake);
        self.datagrams_unblocked.drain(..).for_each(Waker::wake);
        for e in &mut self.stream_opened {
            e.drain(..).for_each(Waker::wake);
        }
        for e in &mut self.stream_available {
            e.drain(..).for_each(Waker::wake);
        }
        wake_all_streams(&mut self.writable);
        wake_all_streams(&mut self.readable);
        wake_all_streams(&mut self.stopped);
    }

    fn close(&mut self, error_code: VarInt, reason: Bytes) {
        self.conn.close(crate::now(), error_code, reason);
        self.terminate(ConnectionError::LocallyClosed);
        self.wake();
    }

    pub(crate) fn wake(&mut self) {
        if let Some(waker) = self.driver_waker.take() {
            waker.wake()
        }
    }

    fn register_driver(&mut self, waker: &Waker) {
        match &mut self.driver_waker {
            Some(existing) => existing.clone_from(waker),
            None => self.driver_waker = Some(waker.clone()),
        }
    }

    fn forward_app_events(&mut self) {
        while let Some(event) = self.conn.poll() {
            use quinn_proto::Event::*;
            match event {
                HandshakeDataReady => {
                    if let Some(waker) = self.on_handshake_data.take() {
                        waker.wake()
                    }
                }
                Connected => {
                    self.connected = true;
                    if let Some(waker) = self.on_connected.take() {
                        waker.wake()
                    }
                    if self.conn.side().is_client() && !self.conn.accepted_0rtt() {
                        // Wake up rejected 0-RTT streams so they can fail
                        // immediately with `ZeroRttRejected` errors.
                        wake_all_streams(&mut self.writable);
                        wake_all_streams(&mut self.readable);
                        wake_all_streams(&mut self.stopped);
                    }
                }
                ConnectionLost { reason } => self.terminate(reason.into()),
                Stream(StreamEvent::Readable { id }) => wake_stream(id, &mut self.readable),
                Stream(StreamEvent::Writable { id }) => wake_stream(id, &mut self.writable),
                Stream(StreamEvent::Finished { id }) => wake_stream(id, &mut self.stopped),
                Stream(StreamEvent::Stopped { id, .. }) => {
                    wake_stream(id, &mut self.stopped);
                    wake_stream(id, &mut self.writable);
                }
                Stream(StreamEvent::Available { dir }) => self.stream_available[dir as usize]
                    .drain(..)
                    .for_each(Waker::wake),
                Stream(StreamEvent::Opened { dir }) => self.stream_opened[dir as usize]
                    .drain(..)
                    .for_each(Waker::wake),
                DatagramReceived => self.datagram_received.drain(..).for_each(Waker::wake),
                DatagramsUnblocked => self.datagrams_unblocked.drain(..).for_each(Waker::wake),
            }
        }
    }

    #[cfg(rustls)]
    fn handshake_data(&self) -> Option<Box<HandshakeData>> {
        self.conn
            .crypto_session()
            .handshake_data()
            .map(|data| data.downcast::<HandshakeData>().unwrap())
    }

    pub(crate) fn check_0rtt(&self) -> bool {
        self.conn.side().is_server() || self.conn.is_handshaking() || self.conn.accepted_0rtt()
    }
}

fn wake_stream(stream: StreamId, wakers: &mut HashMap<StreamId, Waker>) {
    if let Some(waker) = wakers.remove(&stream) {
        waker.wake();
    }
}

fn wake_all_streams(wakers: &mut HashMap<StreamId, Waker>) {
    wakers.drain().for_each(|(_, waker)| waker.wake())
}

// Polled again by the same task, e.g. from h3 or a `select!` loop, a waiter
// must not register another waker each time.
fn register(wakers: &mut VecDeque<Waker>, waker: &Waker) {
    if !wakers.iter().any(|w| w.will_wake(waker)) {
        wakers.push_back(waker.clone());
    }
}

#[derive(Debug)]
pub(crate) struct ConnectionInner {
    state: Mutex<ConnectionState>,
    handle: ConnectionHandle,
    events_tx: Sender<(ConnectionHandle, EndpointEvent)>,
    events_rx: Receiver<ConnectionEvent>,
    // Handles to this connection, not counting its driver.
    ref_count: AtomicUsize,
}

/// A counted handle to a connection, closing it once the last one is dropped.
#[derive(Debug)]
pub(crate) struct ConnectionRef(Shared<ConnectionInner>);

impl Clone for ConnectionRef {
    fn clone(&self) -> Self {
        self.ref_count.fetch_add(1, Ordering::Relaxed);
        Self(self.0.clone())
    }
}

impl Drop for ConnectionRef {
    fn drop(&mut self) {
        if self.ref_count.fetch_sub(1, Ordering::Relaxed) == 1 {
            let mut state = self.state();
            if !state.conn.is_closed() {
                state.close(0u32.into(), Bytes::new());
            }
        }
    }
}

impl Deref for ConnectionRef {
    type Target = ConnectionInner;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl ConnectionInner {
    fn new(
        handle: ConnectionHandle,
        conn: quinn_proto::Connection,
        events_tx: Sender<(ConnectionHandle, EndpointEvent)>,
        events_rx: Receiver<ConnectionEvent>,
    ) -> Self {
        Self {
            state: Mutex::new(ConnectionState {
                conn,
                connected: false,
                error: None,
                worker: None,
                drained: false,
                on_drained: Event::new(),
                driver_waker: None,
                on_connected: None,
                on_handshake_data: None,
                datagram_received: VecDeque::new(),
                datagrams_unblocked: VecDeque::new(),
                stream_opened: [VecDeque::new(), VecDeque::new()],
                stream_available: [VecDeque::new(), VecDeque::new()],
                writable: HashMap::default(),
                readable: HashMap::default(),
                stopped: HashMap::default(),
            }),
            handle,
            events_tx,
            events_rx,
            ref_count: AtomicUsize::new(1),
        }
    }

    #[inline]
    pub(crate) fn state(&self) -> MutexGuard<'_, ConnectionState> {
        self.state.lock()
    }

    #[inline]
    pub(crate) fn try_state(&self) -> Result<MutexGuard<'_, ConnectionState>, ConnectionError> {
        let state = self.state();
        if let Some(error) = &state.error {
            Err(error.clone())
        } else {
            Ok(state)
        }
    }

    async fn run(&self, socket: SocketHandle) {
        let mut timer = Timer::new();
        let mut event_stream = self.events_rx.stream();
        let mut transmitter = Transmitter::new();
        // In-flight sends share this snapshot, so a GSO failure they detect
        // sticks until the next rebind.
        let mut current = Shared::new(socket.current());

        future::poll_fn(|cx| {
            let mut state = self.state();

            while let Poll::Ready(event) = event_stream.poll_next_unpin(cx) {
                let Some(event) = event else {
                    // The events above may have closed the connection.
                    state.forward_app_events();
                    if state.error.is_none() {
                        state.terminate(ConnectionError::TransportError(TransportError {
                            code: TransportErrorCode::INTERNAL_ERROR,
                            frame: None,
                            reason: "endpoint driver exited".into(),
                        }));
                    }
                    return Poll::Ready(());
                };
                match event {
                    ConnectionEvent::Close(error_code, reason) => state.close(error_code, reason),
                    ConnectionEvent::Proto(event) => state.conn.handle_event(event),
                    ConnectionEvent::Rebind => {
                        current = Shared::new(socket.current());
                        state.conn.local_address_changed();
                    }
                }
            }

            let mut keep_going = transmitter.drive(&current, &mut state.conn, cx);
            keep_going |= timer.drive(&mut state.conn, cx);

            // Hold `Drained` back until in-flight sends finish.
            if !state.conn.is_drained() || transmitter.is_empty() {
                while let Some(event) = state.conn.poll_endpoint_events() {
                    let _ = self.events_tx.send((self.handle, event));
                }
            }

            state.forward_app_events();

            if state.conn.is_drained() {
                if transmitter.is_empty() {
                    return Poll::Ready(());
                }
                return Poll::Pending;
            }

            if keep_going {
                cx.waker().wake_by_ref();
            } else {
                state.register_driver(cx.waker());
            }

            Poll::Pending
        })
        .await;

        let mut state = self.state();
        state.drained = true;
        state.on_drained.notify(usize::MAX);
        // Break the reference cycle.
        if let Some(worker) = state.worker.take() {
            worker.detach();
        }
    }
}

macro_rules! conn_fn {
    () => {
        /// The side of the connection (client or server)
        pub fn side(&self) -> Side {
            self.0.state().conn.side()
        }

        /// The local IP address which was used when the peer established
        /// the connection.
        ///
        /// This can be different from the address the endpoint is bound to, in case
        /// the endpoint is bound to a wildcard address like `0.0.0.0` or `::`.
        ///
        /// This will return `None` for clients, or when the platform does not
        /// expose this information.
        pub fn local_ip(&self) -> Option<IpAddr> {
            self.0.state().conn.local_ip()
        }

        /// The peer's UDP address.
        ///
        /// Will panic if called after `poll` has returned `Ready`.
        pub fn remote_address(&self) -> SocketAddr {
            self.0.state().conn.remote_address()
        }

        /// Current best estimate of this connection's latency (round-trip-time).
        pub fn rtt(&self) -> Duration {
            self.0.state().conn.rtt()
        }

        /// Minimum RTT seen on this path, ignoring ack delay.
        pub fn min_rtt(&self) -> Duration {
            self.0.state().conn.min_rtt()
        }

        /// Connection statistics.
        pub fn stats(&self) -> ConnectionStats {
            self.0.state().conn.stats()
        }

        /// Current state of the congestion control algorithm. (For debugging
        /// purposes)
        pub fn congestion_state(&self) -> Box<dyn Controller> {
            self.0.state().conn.congestion_state().clone_box()
        }

        /// Cryptographic identity of the peer.
        pub fn peer_identity(
            &self,
        ) -> Option<Box<Vec<rustls::pki_types::CertificateDer<'static>>>> {
            self.0
                .state()
                .conn
                .crypto_session()
                .peer_identity()
                .map(|v| v.downcast().unwrap())
        }

        /// A stable identifier for this connection
        ///
        /// Peer addresses and connection IDs can change, but this value will remain
        /// fixed for the lifetime of the connection.
        pub fn stable_id(&self) -> usize {
            Shared::as_ptr(&self.0.0) as usize
        }

        /// Derive keying material from this connection's TLS session secrets.
        ///
        /// When both peers call this method with the same `label` and `context`
        /// arguments and `output` buffers of equal length, they will get the
        /// same sequence of bytes in `output`. These bytes are cryptographically
        /// strong and pseudorandom, and are suitable for use as keying material.
        ///
        /// This function fails if called with an empty `output` or called prior to
        /// the handshake completing.
        ///
        /// See [RFC5705](https://tools.ietf.org/html/rfc5705) for more information.
        pub fn export_keying_material(
            &self,
            output: &mut [u8],
            label: &[u8],
            context: &[u8],
        ) -> Result<(), quinn_proto::crypto::ExportKeyingMaterialError> {
            self.0
                .state()
                .conn
                .crypto_session()
                .export_keying_material(output, label, context)
        }
    };
}

/// In-progress connection attempt future
#[derive(Debug)]
#[must_use = "futures/streams/sinks do nothing unless you `.await` or poll them"]
pub struct Connecting(ConnectionRef);

impl Connecting {
    conn_fn!();

    #[track_caller]
    pub(crate) fn new(
        handle: ConnectionHandle,
        conn: quinn_proto::Connection,
        socket: SocketHandle,
        events_tx: Sender<(ConnectionHandle, EndpointEvent)>,
        events_rx: Receiver<ConnectionEvent>,
    ) -> Self {
        let inner = Shared::new(ConnectionInner::new(handle, conn, events_tx, events_rx));
        // Name the task: the caller of this is compio rather than user code, so
        // its location alone does not say what the task is.
        // Unlike the endpoint's worker, this one can be attributed to the user:
        // every path here is a plain `fn`, so the caller reaches us and the
        // console tells a connection they made apart from one they accepted.
        let meta = SpawnMeta::capture().named("quic::connection");
        let worker = compio_runtime::spawn_at(
            {
                let inner = inner.clone();
                async move { inner.run(socket).await }.in_current_span()
            },
            meta,
        );
        inner.state().worker = Some(worker);
        Self(ConnectionRef(inner))
    }

    /// Parameters negotiated during the handshake.
    #[cfg(rustls)]
    pub async fn handshake_data(&mut self) -> Result<Box<HandshakeData>, ConnectionError> {
        future::poll_fn(|cx| {
            let mut state = self.0.try_state()?;
            if let Some(data) = state.handshake_data() {
                return Poll::Ready(Ok(data));
            }

            match &state.on_handshake_data {
                Some(waker) if waker.will_wake(cx.waker()) => {}
                _ => state.on_handshake_data = Some(cx.waker().clone()),
            }

            Poll::Pending
        })
        .await
    }

    /// Convert into a 0-RTT or 0.5-RTT connection at the cost of weakened
    /// security.
    ///
    /// Returns `Ok` immediately if the local endpoint is able to attempt
    /// sending 0/0.5-RTT data. If so, the returned [`Connection`] can be used
    /// to send application data without waiting for the rest of the handshake
    /// to complete, at the cost of weakened cryptographic security guarantees.
    /// The [`Connection::accepted_0rtt`] method resolves when the handshake
    /// does complete, at which point subsequently opened streams and written
    /// data will have full cryptographic protection.
    ///
    /// ## Outgoing
    ///
    /// For outgoing connections, the initial attempt to convert to a
    /// [`Connection`] which sends 0-RTT data will proceed if the
    /// [`crypto::ClientConfig`][crate::crypto::ClientConfig] attempts to resume
    /// a previous TLS session. However, **the remote endpoint may not actually
    /// _accept_ the 0-RTT data**--yet still accept the connection attempt in
    /// general. This possibility is conveyed through the
    /// [`Connection::accepted_0rtt`] method--when the handshake completes, it
    /// resolves to true if the 0-RTT data was accepted and false if it was
    /// rejected. If it was rejected, the existence of streams opened and other
    /// application data sent prior to the handshake completing will not be
    /// conveyed to the remote application, and local operations on them will
    /// return `ZeroRttRejected` errors.
    ///
    /// A server may reject 0-RTT data at its discretion, but accepting 0-RTT
    /// data requires the relevant resumption state to be stored in the server,
    /// which servers may limit or lose for various reasons including not
    /// persisting resumption state across server restarts.
    ///
    /// ## Incoming
    ///
    /// For incoming connections, conversion to 0.5-RTT will always fully
    /// succeed. `into_0rtt` will always return `Ok` and
    /// [`Connection::accepted_0rtt`] will always resolve to true.
    ///
    /// ## Security
    ///
    /// On outgoing connections, this enables transmission of 0-RTT data, which
    /// is vulnerable to replay attacks, and should therefore never invoke
    /// non-idempotent operations.
    ///
    /// On incoming connections, this enables transmission of 0.5-RTT data,
    /// which may be sent before TLS client authentication has occurred, and
    /// should therefore not be used to send data for which client
    /// authentication is being used.
    pub fn into_0rtt(self) -> Result<Connection, Self> {
        let is_ok = {
            let state = self.0.state();
            state.conn.has_0rtt() || state.conn.side().is_server()
        };
        if is_ok {
            Ok(Connection(self.0.clone()))
        } else {
            Err(self)
        }
    }
}

impl Future for Connecting {
    type Output = Result<Connection, ConnectionError>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut state = self.0.try_state()?;

        if state.connected {
            return Poll::Ready(Ok(Connection(self.0.clone())));
        }

        match &state.on_connected {
            Some(waker) if waker.will_wake(cx.waker()) => {}
            _ => state.on_connected = Some(cx.waker().clone()),
        }

        Poll::Pending
    }
}

/// A QUIC connection.
///
/// Once every handle, including streams, is dropped, the connection is closed
/// with error code 0, abandoning any data not yet delivered.
#[derive(Debug, Clone)]
pub struct Connection(ConnectionRef);

impl Connection {
    conn_fn!();

    /// Update traffic keys spontaneously
    ///
    /// This primarily exists for testing purposes.
    pub fn force_key_update(&self) {
        self.0.state().conn.force_key_update()
    }

    /// Parameters negotiated during the handshake.
    #[cfg(rustls)]
    pub fn handshake_data(&mut self) -> Result<Box<HandshakeData>, ConnectionError> {
        Ok(self.0.try_state()?.handshake_data().unwrap())
    }

    /// Compute the maximum size of datagrams that may be passed to
    /// [`send_datagram()`](Self::send_datagram).
    ///
    /// Returns `None` if datagrams are unsupported by the peer or disabled
    /// locally.
    ///
    /// This may change over the lifetime of a connection according to variation
    /// in the path MTU estimate. The peer can also enforce an arbitrarily small
    /// fixed limit, but if the peer's limit is large this is guaranteed to be a
    /// little over a kilobyte at minimum.
    ///
    /// Not necessarily the maximum size of received datagrams.
    pub fn max_datagram_size(&self) -> Option<usize> {
        self.0.state().conn.datagrams().max_size()
    }

    /// Bytes available in the outgoing datagram buffer.
    ///
    /// When greater than zero, calling [`send_datagram()`](Self::send_datagram)
    /// with a datagram of at most this size is guaranteed not to cause older
    /// datagrams to be dropped.
    pub fn datagram_send_buffer_space(&self) -> usize {
        self.0.state().conn.datagrams().send_buffer_space()
    }

    /// Modify the number of remotely initiated unidirectional streams that may
    /// be concurrently open.
    ///
    /// No streams may be opened by the peer unless fewer than `count` are
    /// already open. Large `count`s increase both minimum and worst-case
    /// memory consumption.
    pub fn set_max_concurrent_uni_streams(&self, count: VarInt) {
        let mut state = self.0.state();
        state.conn.set_max_concurrent_streams(Dir::Uni, count);
        // May need to send MAX_STREAMS to make progress
        state.wake();
    }

    /// See [`quinn_proto::TransportConfig::send_window()`]
    pub fn set_send_window(&self, send_window: u64) {
        let mut state = self.0.state();
        state.conn.set_send_window(send_window);
        state.wake();
    }

    /// See [`quinn_proto::TransportConfig::receive_window()`]
    pub fn set_receive_window(&self, receive_window: VarInt) {
        let mut state = self.0.state();
        state.conn.set_receive_window(receive_window);
        state.wake();
    }

    /// Modify the number of remotely initiated bidirectional streams that may
    /// be concurrently open.
    ///
    /// No streams may be opened by the peer unless fewer than `count` are
    /// already open. Large `count`s increase both minimum and worst-case
    /// memory consumption.
    pub fn set_max_concurrent_bi_streams(&self, count: VarInt) {
        let mut state = self.0.state();
        state.conn.set_max_concurrent_streams(Dir::Bi, count);
        // May need to send MAX_STREAMS to make progress
        state.wake();
    }

    /// Close the connection immediately.
    ///
    /// Pending operations will fail immediately with
    /// [`ConnectionError::LocallyClosed`]. No more data is sent to the peer
    /// and the peer may drop buffered data upon receiving
    /// the CONNECTION_CLOSE frame.
    ///
    /// `error_code` and `reason` are not interpreted, and are provided directly
    /// to the peer.
    ///
    /// `reason` will be truncated to fit in a single packet with overhead; to
    /// improve odds that it is preserved in full, it should be kept under
    /// 1KiB.
    ///
    /// # Gracefully closing a connection
    ///
    /// Only the peer last receiving application data can be certain that all
    /// data is delivered. The only reliable action it can then take is to
    /// close the connection, potentially with a custom error code. The
    /// delivery of the final CONNECTION_CLOSE frame is very likely if both
    /// endpoints stay online long enough, and [`Endpoint::shutdown()`] can
    /// be used to provide sufficient time. Otherwise, the remote peer will
    /// time out the connection, provided that the idle timeout is not
    /// disabled.
    ///
    /// The sending side can not guarantee all stream data is delivered to the
    /// remote application. It only knows the data is delivered to the QUIC
    /// stack of the remote endpoint. Once the local side sends a
    /// CONNECTION_CLOSE frame in response to calling [`close()`] the remote
    /// endpoint may drop any data it received but is as yet undelivered to
    /// the application, including data that was acknowledged as received to
    /// the local endpoint.
    ///
    /// [`ConnectionError::LocallyClosed`]: ConnectionError::LocallyClosed
    /// [`Endpoint::shutdown()`]: crate::Endpoint::shutdown
    /// [`close()`]: Connection::close
    pub fn close(&self, error_code: VarInt, reason: &[u8]) {
        self.0
            .state()
            .close(error_code, Bytes::copy_from_slice(reason));
    }

    /// Wait for the connection to be closed for any reason.
    pub async fn closed(&self) -> ConnectionError {
        // Wait for the worker to finish without owning its handle: dropping
        // this future must not cancel the task that drives the connection.
        loop {
            let listener = {
                let state = self.0.state();
                if state.drained {
                    break;
                }
                state.on_drained.listen()
            };
            listener.await;
        }

        self.0.try_state().unwrap_err()
    }

    /// If the connection is closed, the reason why.
    ///
    /// Returns `None` if the connection is still open.
    pub fn close_reason(&self) -> Option<ConnectionError> {
        self.0.try_state().err()
    }

    fn poll_recv_datagram(&self, cx: &mut Context) -> Poll<Result<Bytes, ConnectionError>> {
        let mut state = self.0.try_state()?;
        if let Some(bytes) = state.conn.datagrams().recv() {
            return Poll::Ready(Ok(bytes));
        }
        register(&mut state.datagram_received, cx.waker());
        Poll::Pending
    }

    /// Try to receive an application datagram. Returns None if no datagram is
    /// available.
    pub fn try_recv_datagram(&self) -> Result<Option<Bytes>, ConnectionError> {
        let mut state = self.0.try_state()?;
        Ok(state.conn.datagrams().recv())
    }

    /// Receive an application datagram.
    pub async fn recv_datagram(&self) -> Result<Bytes, ConnectionError> {
        future::poll_fn(|cx| self.poll_recv_datagram(cx)).await
    }

    /// Receive multiple application datagrams. Waits for at least one, then
    /// fills `bufs` with as many as are available and returns how many were
    /// written.
    pub async fn recv_datagrams(&self, bufs: &mut [Bytes]) -> Result<usize, ConnectionError> {
        if bufs.is_empty() {
            return Ok(0);
        }
        future::poll_fn(|cx| {
            let mut state = self.0.try_state()?;
            let mut datagrams = state.conn.datagrams();
            let n = bufs
                .iter_mut()
                .map_while(|buf| datagrams.recv().map(|datagram| *buf = datagram))
                .count();
            if n > 0 {
                return Poll::Ready(Ok(n));
            }
            register(&mut state.datagram_received, cx.waker());
            Poll::Pending
        })
        .await
    }

    fn try_send_datagram(
        &self,
        cx: Option<&mut Context>,
        data: Bytes,
    ) -> Result<(), Result<SendDatagramError, Bytes>> {
        use quinn_proto::SendDatagramError::*;
        let mut state = self.0.try_state().map_err(|e| Ok(e.into()))?;
        state
            .conn
            .datagrams()
            .send(data, cx.is_none())
            .map_err(|err| match err {
                UnsupportedByPeer => Ok(SendDatagramError::UnsupportedByPeer),
                Disabled => Ok(SendDatagramError::Disabled),
                TooLarge => Ok(SendDatagramError::TooLarge),
                Blocked(data) => {
                    register(&mut state.datagrams_unblocked, cx.unwrap().waker());
                    Err(data)
                }
            })?;
        state.wake();
        Ok(())
    }

    /// Transmit `data` as an unreliable, unordered application datagram.
    ///
    /// Application datagrams are a low-level primitive. They may be lost or
    /// delivered out of order, and `data` must both fit inside a single
    /// QUIC packet and be smaller than the maximum dictated by the peer.
    pub fn send_datagram(&self, data: Bytes) -> Result<(), SendDatagramError> {
        self.try_send_datagram(None, data).map_err(Result::unwrap)
    }

    /// Transmit `data` as an unreliable, unordered application datagram.
    ///
    /// Unlike [`send_datagram()`], this method will wait for buffer space
    /// during congestion conditions, which effectively prioritizes old
    /// datagrams over new datagrams.
    ///
    /// See [`send_datagram()`] for details.
    ///
    /// [`send_datagram()`]: Connection::send_datagram
    pub async fn send_datagram_wait(&self, data: Bytes) -> Result<(), SendDatagramError> {
        let mut data = Some(data);
        future::poll_fn(
            |cx| match self.try_send_datagram(Some(cx), data.take().unwrap()) {
                Ok(()) => Poll::Ready(Ok(())),
                Err(Ok(e)) => Poll::Ready(Err(e)),
                Err(Err(b)) => {
                    data.replace(b);
                    Poll::Pending
                }
            },
        )
        .await
    }

    fn poll_open_stream(
        &self,
        cx: Option<&mut Context>,
        dir: Dir,
    ) -> Poll<Result<(StreamId, bool), ConnectionError>> {
        let mut state = self.0.try_state()?;
        if let Some(stream) = state.conn.streams().open(dir) {
            Poll::Ready(Ok((
                stream,
                state.conn.side().is_client() && state.conn.is_handshaking(),
            )))
        } else {
            if let Some(cx) = cx {
                register(&mut state.stream_available[dir as usize], cx.waker());
            }
            Poll::Pending
        }
    }

    /// Initiate a new outgoing unidirectional stream.
    ///
    /// Streams are cheap and instantaneous to open. As a consequence, the peer
    /// won't be notified that a stream has been opened until the stream is
    /// actually used.
    pub fn open_uni(&self) -> Result<SendStream, OpenStreamError> {
        if let Poll::Ready((stream, is_0rtt)) = self.poll_open_stream(None, Dir::Uni)? {
            Ok(SendStream::new(self.0.clone(), stream, is_0rtt))
        } else {
            Err(OpenStreamError::StreamsExhausted)
        }
    }

    /// Initiate a new outgoing unidirectional stream.
    ///
    /// Unlike [`open_uni()`], this method will wait for the connection to allow
    /// a new stream to be opened.
    ///
    /// See [`open_uni()`] for details.
    ///
    /// [`open_uni()`]: crate::Connection::open_uni
    pub async fn open_uni_wait(&self) -> Result<SendStream, ConnectionError> {
        let (stream, is_0rtt) =
            future::poll_fn(|cx| self.poll_open_stream(Some(cx), Dir::Uni)).await?;
        Ok(SendStream::new(self.0.clone(), stream, is_0rtt))
    }

    /// Initiate a new outgoing bidirectional stream.
    ///
    /// Streams are cheap and instantaneous to open. As a consequence, the peer
    /// won't be notified that a stream has been opened until the stream is
    /// actually used.
    pub fn open_bi(&self) -> Result<(SendStream, RecvStream), OpenStreamError> {
        if let Poll::Ready((stream, is_0rtt)) = self.poll_open_stream(None, Dir::Bi)? {
            Ok((
                SendStream::new(self.0.clone(), stream, is_0rtt),
                RecvStream::new(self.0.clone(), stream, is_0rtt),
            ))
        } else {
            Err(OpenStreamError::StreamsExhausted)
        }
    }

    /// Initiate a new outgoing bidirectional stream.
    ///
    /// Unlike [`open_bi()`], this method will wait for the connection to allow
    /// a new stream to be opened.
    ///
    /// See [`open_bi()`] for details.
    ///
    /// [`open_bi()`]: crate::Connection::open_bi
    pub async fn open_bi_wait(&self) -> Result<(SendStream, RecvStream), ConnectionError> {
        let (stream, is_0rtt) =
            future::poll_fn(|cx| self.poll_open_stream(Some(cx), Dir::Bi)).await?;
        Ok((
            SendStream::new(self.0.clone(), stream, is_0rtt),
            RecvStream::new(self.0.clone(), stream, is_0rtt),
        ))
    }

    fn poll_accept_stream(
        &self,
        cx: &mut Context,
        dir: Dir,
    ) -> Poll<Result<(StreamId, bool), ConnectionError>> {
        let mut state = self.0.try_state()?;
        if let Some(stream) = state.conn.streams().accept(dir) {
            state.wake();
            Poll::Ready(Ok((stream, state.conn.is_handshaking())))
        } else {
            register(&mut state.stream_opened[dir as usize], cx.waker());
            Poll::Pending
        }
    }

    /// Accept the next incoming uni-directional stream
    pub async fn accept_uni(&self) -> Result<RecvStream, ConnectionError> {
        let (stream, is_0rtt) = future::poll_fn(|cx| self.poll_accept_stream(cx, Dir::Uni)).await?;
        Ok(RecvStream::new(self.0.clone(), stream, is_0rtt))
    }

    /// Accept the next incoming bidirectional stream
    ///
    /// **Important Note**: The `Connection` that calls [`open_bi()`] must write
    /// to its [`SendStream`] before the other `Connection` is able to
    /// `accept_bi()`. Calling [`open_bi()`] then waiting on the [`RecvStream`]
    /// without writing anything to [`SendStream`] will never succeed.
    ///
    /// [`accept_bi()`]: crate::Connection::accept_bi
    /// [`open_bi()`]: crate::Connection::open_bi
    /// [`SendStream`]: crate::SendStream
    /// [`RecvStream`]: crate::RecvStream
    pub async fn accept_bi(&self) -> Result<(SendStream, RecvStream), ConnectionError> {
        let (stream, is_0rtt) = future::poll_fn(|cx| self.poll_accept_stream(cx, Dir::Bi)).await?;
        Ok((
            SendStream::new(self.0.clone(), stream, is_0rtt),
            RecvStream::new(self.0.clone(), stream, is_0rtt),
        ))
    }

    /// Wait for the connection to be fully established.
    ///
    /// For clients, the resulting value indicates if 0-RTT was accepted. For
    /// servers, the resulting value is meaningless.
    pub async fn accepted_0rtt(&self) -> Result<bool, ConnectionError> {
        future::poll_fn(|cx| {
            let mut state = self.0.try_state()?;

            if state.connected {
                return Poll::Ready(Ok(state.conn.accepted_0rtt()));
            }

            match &state.on_connected {
                Some(waker) if waker.will_wake(cx.waker()) => {}
                _ => state.on_connected = Some(cx.waker().clone()),
            }

            Poll::Pending
        })
        .await
    }
}

impl PartialEq for Connection {
    fn eq(&self, other: &Self) -> bool {
        Shared::ptr_eq(&self.0.0, &other.0.0)
    }
}

impl Eq for Connection {}

struct Timer(Option<(Instant, Sleep)>);

impl Timer {
    fn new() -> Self {
        Self(None)
    }

    fn drive(&mut self, conn: &mut quinn_proto::Connection, cx: &mut Context<'_>) -> bool {
        let Some(deadline) = conn.poll_timeout() else {
            self.0 = None;
            return false;
        };

        let now = crate::now();
        if now >= deadline {
            conn.handle_timeout(now);
            self.0 = None;
            return true;
        }

        if matches!(&self.0, Some((cached, _)) if *cached != deadline) {
            self.0 = None;
        }
        let (_, sleep) = self
            .0
            .get_or_insert_with(|| (deadline, sleep_until(deadline)));
        if Pin::new(sleep).poll(cx).is_pending() {
            return false;
        }

        conn.handle_timeout(crate::now());
        self.0 = None;
        true
    }
}

struct InFlight {
    segments: usize,
    fut: LocalBoxFuture<'static, Vec<u8>>,
}

struct Transmitter {
    spare: Option<Vec<u8>>,
    in_flight: VecDeque<InFlight>,
    in_flight_segments: usize,
}

impl Transmitter {
    fn new() -> Self {
        Self {
            spare: None,
            in_flight: VecDeque::new(),
            in_flight_segments: 0,
        }
    }

    fn is_empty(&self) -> bool {
        self.in_flight.is_empty()
    }

    fn drive(
        &mut self,
        socket: &Shared<Socket>,
        conn: &mut quinn_proto::Connection,
        cx: &mut Context<'_>,
    ) -> bool {
        const MAX_UDP_PAYLOAD: usize = 65507;
        // Same as quinn.
        const MAX_TRANSMIT_DATAGRAMS: usize = 20;

        // Drops empty buffers and ones `Vec` doubled after an MTU rise.
        fn reuse(spare: &mut Option<Vec<u8>>, buf: Vec<u8>) {
            if (1..=MAX_UDP_PAYLOAD).contains(&buf.capacity()) {
                spare.get_or_insert(buf);
            }
        }

        let spare = &mut self.spare;
        let in_flight_segments = &mut self.in_flight_segments;
        self.in_flight
            .retain_mut(|tx| match tx.fut.as_mut().poll(cx) {
                Poll::Ready(buf) => {
                    *in_flight_segments -= tx.segments;
                    reuse(spare, buf);
                    false
                }
                Poll::Pending => true,
            });

        // Larger GSO batches than the max UDP payload over IPv4 fail with
        // `EMSGSIZE`.
        let max_datagrams = socket
            .max_gso_segments()
            .min(MAX_UDP_PAYLOAD / conn.current_mtu() as usize)
            .max(1);

        let mut sent_segments = 0;
        // The close must not wait: the next timer may drain the connection.
        while (self.in_flight_segments < MAX_TRANSMIT_DATAGRAMS
            && sent_segments < MAX_TRANSMIT_DATAGRAMS)
            || conn.is_closed()
        {
            let mut buf = self.spare.take().unwrap_or_default();
            buf.clear();
            let Some(transmit) = conn.poll_transmit(crate::now(), max_datagrams, &mut buf) else {
                reuse(&mut self.spare, buf);
                return false;
            };

            let segments = match transmit.segment_size {
                Some(size) => transmit.size.div_ceil(size),
                None => 1,
            };
            sent_segments += segments;

            let socket = socket.clone();
            let mut fut = Box::pin(async move { socket.send(buf, &transmit).await });
            match fut.as_mut().poll(cx) {
                Poll::Ready(buf) => reuse(&mut self.spare, buf),
                Poll::Pending => {
                    self.in_flight_segments += segments;
                    self.in_flight.push_back(InFlight { segments, fut });
                }
            }
        }
        self.in_flight.is_empty()
    }
}

/// Reasons why a connection might be lost
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum ConnectionError {
    /// The peer doesn't implement any supported version
    #[error("peer doesn't implement any supported version")]
    VersionMismatch,
    /// The peer violated the QUIC specification as understood by this
    /// implementation
    #[error(transparent)]
    TransportError(#[from] quinn_proto::TransportError),
    /// The peer's QUIC stack aborted the connection automatically
    #[error("aborted by peer: {0}")]
    ConnectionClosed(quinn_proto::ConnectionClose),
    /// The peer closed the connection
    #[error("closed by peer: {0}")]
    ApplicationClosed(quinn_proto::ApplicationClose),
    /// The peer is unable to continue processing this connection, usually due
    /// to having restarted
    #[error("reset by peer")]
    Reset,
    /// Communication with the peer has lapsed for longer than the negotiated
    /// idle timeout
    ///
    /// If neither side is sending keep-alives, a connection will time out after
    /// a long enough idle period even if the peer is still reachable. See
    /// also [`TransportConfig::max_idle_timeout()`](quinn_proto::TransportConfig::max_idle_timeout())
    /// and [`TransportConfig::keep_alive_interval()`](quinn_proto::TransportConfig::keep_alive_interval()).
    #[error("timed out")]
    TimedOut,
    /// The local application closed the connection
    #[error("closed")]
    LocallyClosed,
    /// The connection could not be created because not enough of the CID space
    /// is available
    ///
    /// Try using longer connection IDs.
    #[error("CIDs exhausted")]
    CidsExhausted,
}

impl From<quinn_proto::ConnectionError> for ConnectionError {
    fn from(value: quinn_proto::ConnectionError) -> Self {
        use quinn_proto::ConnectionError::*;

        match value {
            VersionMismatch => ConnectionError::VersionMismatch,
            TransportError(e) => ConnectionError::TransportError(e),
            ConnectionClosed(e) => ConnectionError::ConnectionClosed(e),
            ApplicationClosed(e) => ConnectionError::ApplicationClosed(e),
            Reset => ConnectionError::Reset,
            TimedOut => ConnectionError::TimedOut,
            LocallyClosed => ConnectionError::LocallyClosed,
            CidsExhausted => ConnectionError::CidsExhausted,
        }
    }
}

/// Errors that can arise when sending a datagram
#[derive(Debug, Error, Clone, Eq, PartialEq)]
pub enum SendDatagramError {
    /// The peer does not support receiving datagram frames
    #[error("datagrams not supported by peer")]
    UnsupportedByPeer,
    /// Datagram support is disabled locally
    #[error("datagram support disabled")]
    Disabled,
    /// The datagram is larger than the connection can currently accommodate
    ///
    /// Indicates that the path MTU minus overhead or the limit advertised by
    /// the peer has been exceeded.
    #[error("datagram too large")]
    TooLarge,
    /// The connection was lost
    #[error("connection lost")]
    ConnectionLost(#[from] ConnectionError),
}

/// Errors that can arise when trying to open a stream
#[derive(Debug, Error, Clone, Eq, PartialEq)]
pub enum OpenStreamError {
    /// The connection was lost
    #[error("connection lost")]
    ConnectionLost(#[from] ConnectionError),
    /// The streams in the given direction are currently exhausted
    #[error("streams exhausted")]
    StreamsExhausted,
}

#[cfg(feature = "h3")]
pub(crate) mod h3_impl {
    use std::sync::Arc;

    use compio_buf::bytes::Buf;
    use futures_util::ready;
    use h3::{
        error::Code,
        quic::{self, ConnectionErrorIncoming, StreamErrorIncoming, WriteBuf},
    };
    use h3_datagram::{
        datagram::EncodedDatagram,
        quic_traits::{
            DatagramConnectionExt, RecvDatagram, SendDatagram, SendDatagramErrorIncoming,
        },
    };

    use super::*;
    use crate::send_stream::h3_impl::SendStream;

    impl From<ConnectionError> for ConnectionErrorIncoming {
        fn from(e: ConnectionError) -> Self {
            use ConnectionError::*;
            match e {
                ApplicationClosed(e) => Self::ApplicationClose {
                    error_code: e.error_code.into_inner(),
                },
                ConnectionClosed(e) => Self::ConnectionClosed {
                    error_code: e.error_code.into(),
                },
                TimedOut => Self::Timeout,

                e => Self::Undefined(Arc::new(e)),
            }
        }
    }

    impl From<ConnectionError> for StreamErrorIncoming {
        fn from(e: ConnectionError) -> Self {
            Self::ConnectionErrorIncoming {
                connection_error: e.into(),
            }
        }
    }

    impl From<SendDatagramError> for SendDatagramErrorIncoming {
        fn from(e: SendDatagramError) -> Self {
            use SendDatagramError::*;
            match e {
                UnsupportedByPeer | Disabled => Self::NotAvailable,
                TooLarge => Self::TooLarge,
                ConnectionLost(e) => Self::ConnectionError(e.into()),
            }
        }
    }

    impl<B> SendDatagram<B> for Connection
    where
        B: Buf,
    {
        fn send_datagram<T: Into<EncodedDatagram<B>>>(
            &mut self,
            data: T,
        ) -> Result<(), SendDatagramErrorIncoming> {
            let mut buf: EncodedDatagram<B> = data.into();
            let buf = buf.copy_to_bytes(buf.remaining());
            Ok(Connection::send_datagram(self, buf)?)
        }
    }

    impl RecvDatagram for Connection {
        type Buffer = Bytes;

        fn poll_incoming_datagram(
            &mut self,
            cx: &mut core::task::Context<'_>,
        ) -> Poll<Result<Self::Buffer, ConnectionErrorIncoming>> {
            Poll::Ready(Ok(ready!(self.poll_recv_datagram(cx))?))
        }
    }

    impl<B: Buf> DatagramConnectionExt<B> for Connection {
        type RecvDatagramHandler = Self;
        type SendDatagramHandler = Self;

        fn send_datagram_handler(&self) -> Self::SendDatagramHandler {
            self.clone()
        }

        fn recv_datagram_handler(&self) -> Self::RecvDatagramHandler {
            self.clone()
        }
    }

    /// Bidirectional stream.
    pub struct BidiStream<B> {
        send: SendStream<B>,
        recv: RecvStream,
    }

    impl<B> BidiStream<B> {
        pub(crate) fn new(conn: ConnectionRef, stream: StreamId, is_0rtt: bool) -> Self {
            Self {
                send: SendStream::new(conn.clone(), stream, is_0rtt),
                recv: RecvStream::new(conn, stream, is_0rtt),
            }
        }
    }

    impl<B> quic::BidiStream<B> for BidiStream<B>
    where
        B: Buf,
    {
        type RecvStream = RecvStream;
        type SendStream = SendStream<B>;

        fn split(self) -> (Self::SendStream, Self::RecvStream) {
            (self.send, self.recv)
        }
    }

    impl<B> quic::RecvStream for BidiStream<B>
    where
        B: Buf,
    {
        type Buf = Bytes;

        fn poll_data(
            &mut self,
            cx: &mut Context<'_>,
        ) -> Poll<Result<Option<Self::Buf>, StreamErrorIncoming>> {
            self.recv.poll_data(cx)
        }

        fn stop_sending(&mut self, error_code: u64) {
            self.recv.stop_sending(error_code)
        }

        fn recv_id(&self) -> quic::StreamId {
            self.recv.recv_id()
        }
    }

    impl<B> quic::SendStream<B> for BidiStream<B>
    where
        B: Buf,
    {
        fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), StreamErrorIncoming>> {
            self.send.poll_ready(cx)
        }

        fn send_data<T: Into<WriteBuf<B>>>(&mut self, data: T) -> Result<(), StreamErrorIncoming> {
            self.send.send_data(data)
        }

        fn poll_finish(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), StreamErrorIncoming>> {
            self.send.poll_finish(cx)
        }

        fn reset(&mut self, reset_code: u64) {
            self.send.reset(reset_code)
        }

        fn send_id(&self) -> quic::StreamId {
            self.send.send_id()
        }
    }

    impl<B> quic::SendStreamUnframed<B> for BidiStream<B>
    where
        B: Buf,
    {
        fn poll_send<D: Buf>(
            &mut self,
            cx: &mut Context<'_>,
            buf: &mut D,
        ) -> Poll<Result<usize, StreamErrorIncoming>> {
            self.send.poll_send(cx, buf)
        }
    }

    impl<B> quic::Is0rtt for BidiStream<B> {
        fn is_0rtt(&self) -> bool {
            self.recv.is_0rtt()
        }
    }

    /// Stream opener.
    #[derive(Clone)]
    pub struct OpenStreams(Connection);

    impl<B> quic::OpenStreams<B> for OpenStreams
    where
        B: Buf,
    {
        type BidiStream = BidiStream<B>;
        type SendStream = SendStream<B>;

        fn poll_open_bidi(
            &mut self,
            cx: &mut Context<'_>,
        ) -> Poll<Result<Self::BidiStream, StreamErrorIncoming>> {
            let (stream, is_0rtt) = ready!(self.0.poll_open_stream(Some(cx), Dir::Bi))?;
            Poll::Ready(Ok(BidiStream::new(self.0.0.clone(), stream, is_0rtt)))
        }

        fn poll_open_send(
            &mut self,
            cx: &mut Context<'_>,
        ) -> Poll<Result<Self::SendStream, StreamErrorIncoming>> {
            let (stream, is_0rtt) = ready!(self.0.poll_open_stream(Some(cx), Dir::Uni))?;
            Poll::Ready(Ok(SendStream::new(self.0.0.clone(), stream, is_0rtt)))
        }

        fn close(&mut self, code: Code, reason: &[u8]) {
            self.0
                .close(code.value().try_into().expect("invalid code"), reason)
        }
    }

    impl<B> quic::OpenStreams<B> for Connection
    where
        B: Buf,
    {
        type BidiStream = BidiStream<B>;
        type SendStream = SendStream<B>;

        fn poll_open_bidi(
            &mut self,
            cx: &mut Context<'_>,
        ) -> Poll<Result<Self::BidiStream, StreamErrorIncoming>> {
            let (stream, is_0rtt) = ready!(self.poll_open_stream(Some(cx), Dir::Bi))?;
            Poll::Ready(Ok(BidiStream::new(self.0.clone(), stream, is_0rtt)))
        }

        fn poll_open_send(
            &mut self,
            cx: &mut Context<'_>,
        ) -> Poll<Result<Self::SendStream, StreamErrorIncoming>> {
            let (stream, is_0rtt) = ready!(self.poll_open_stream(Some(cx), Dir::Uni))?;
            Poll::Ready(Ok(SendStream::new(self.0.clone(), stream, is_0rtt)))
        }

        fn close(&mut self, code: Code, reason: &[u8]) {
            Connection::close(self, code.value().try_into().expect("invalid code"), reason)
        }
    }

    impl<B> quic::Connection<B> for Connection
    where
        B: Buf,
    {
        type OpenStreams = OpenStreams;
        type RecvStream = RecvStream;

        fn poll_accept_recv(
            &mut self,
            cx: &mut std::task::Context<'_>,
        ) -> Poll<Result<Self::RecvStream, ConnectionErrorIncoming>> {
            let (stream, is_0rtt) = ready!(self.poll_accept_stream(cx, Dir::Uni))?;
            Poll::Ready(Ok(RecvStream::new(self.0.clone(), stream, is_0rtt)))
        }

        fn poll_accept_bidi(
            &mut self,
            cx: &mut std::task::Context<'_>,
        ) -> Poll<Result<Self::BidiStream, ConnectionErrorIncoming>> {
            let (stream, is_0rtt) = ready!(self.poll_accept_stream(cx, Dir::Bi))?;
            Poll::Ready(Ok(BidiStream::new(self.0.clone(), stream, is_0rtt)))
        }

        fn opener(&self) -> Self::OpenStreams {
            OpenStreams(self.clone())
        }
    }
}
