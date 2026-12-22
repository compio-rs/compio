use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use compio_quic::{ConnectionError, Endpoint, TransportConfig, VarInt};
use compio_runtime::{
    Runtime,
    time::{Clock, sleep, timeout},
};
use futures_util::join;

mod common;
use common::{config_pair, subscribe};

/// The system clock shifted forward by an adjustable offset.
#[derive(Default)]
struct ShiftedClock(Mutex<Duration>);

impl ShiftedClock {
    fn advance(&self, by: Duration) {
        *self.0.lock().unwrap() += by;
    }
}

impl Clock for ShiftedClock {
    fn now(&self) -> Instant {
        Instant::now() + *self.0.lock().unwrap()
    }
}

#[test]
fn idle_timeout_follows_runtime_clock() {
    const IDLE: Duration = Duration::from_secs(60);

    let _guard = subscribe();

    let clock = Arc::new(ShiftedClock::default());
    let runtime = Runtime::builder().clock(clock.clone()).build().unwrap();
    runtime.block_on(async move {
        let mut transport = TransportConfig::default();
        transport.max_idle_timeout(Some(IDLE.try_into().unwrap()));
        let (server_config, client_config) = config_pair(Some(transport));

        let server = Endpoint::server("127.0.0.1:0", server_config)
            .await
            .unwrap();
        let server_addr = server.local_addr().unwrap();
        let client = Endpoint::client("127.0.0.1:0").await.unwrap();

        let (client_conn, server_conn) = join!(
            async {
                client
                    .connect(server_addr, "localhost", Some(client_config))
                    .unwrap()
                    .await
                    .unwrap()
            },
            async { server.wait_incoming().await.unwrap().await.unwrap() },
        );

        // Let the handshake's last packets and acknowledgements settle. A
        // packet still in flight across the jump below would measure the jump
        // as round-trip time, and the idle timeout is at least three probe
        // timeouts.
        sleep(Duration::from_millis(200)).await;

        // Jump the runtime's clock past the idle timeout. Only the runtime's
        // clock moves, so the connections can only notice if they read it.
        let started = Instant::now();
        clock.advance(IDLE * 2);
        // Wake the driver, so that the timers now due fire without waiting
        // for the real-time duration they were scheduled with.
        sleep(Duration::from_millis(1)).await;

        let (client_err, server_err) = timeout(Duration::from_secs(10), async {
            join!(client_conn.closed(), server_conn.closed())
        })
        .await
        .expect("idle timeout should follow the runtime's clock");
        // In real time this takes a moment, not the idle timeout.
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "took {:?} in real time",
            started.elapsed()
        );
        // Both idle timers are due at once. The side that handles its timer
        // first drops the connection silently; a packet the other side sends
        // before its own timer is handled is answered with a stateless reset.
        let errs = [client_err, server_err];
        assert!(errs.contains(&ConnectionError::TimedOut), "{errs:?}");
        assert!(
            errs.iter()
                .all(|e| matches!(e, ConnectionError::TimedOut | ConnectionError::Reset)),
            "{errs:?}"
        );

        drop((client_conn, server_conn));
        let (client_res, server_res) = join!(client.shutdown(), server.shutdown());
        client_res.unwrap();
        server_res.unwrap();
    });
}

#[test]
fn close_survives_stall_past_closing_period() {
    let _guard = subscribe();

    let clock = Arc::new(ShiftedClock::default());
    // Run due timers before the connection driver is polled again.
    let runtime = Runtime::builder()
        .clock(clock.clone())
        .max_polls_per_tick(1)
        .build()
        .unwrap();
    runtime.block_on(async move {
        // A timer due during the stall besides the closing one.
        let mut transport = TransportConfig::default();
        transport.keep_alive_interval(Some(Duration::from_secs(1)));
        let (server_config, client_config) = config_pair(Some(transport));

        let server = Endpoint::server("127.0.0.1:0", server_config)
            .await
            .unwrap();
        let server_addr = server.local_addr().unwrap();
        let client = Endpoint::client("127.0.0.1:0").await.unwrap();

        let (client_conn, server_conn) = join!(
            async {
                client
                    .connect(server_addr, "localhost", Some(client_config))
                    .unwrap()
                    .await
                    .unwrap()
            },
            async { server.wait_incoming().await.unwrap().await.unwrap() },
        );
        sleep(Duration::from_millis(200)).await;

        // Spawned, as `block_on` polls woken tasks before timers.
        compio_runtime::spawn({
            let (conn, clock) = (server_conn.clone(), clock.clone());
            async move {
                conn.close(VarInt::from_u32(7), b"bye");
                clock.advance(Duration::from_secs(5));
            }
        })
        .await
        .unwrap();

        // Not `closed`: the client's own close is answered with a stateless reset.
        let res = timeout(Duration::from_secs(2), client_conn.accept_uni())
            .await
            .expect("CONNECTION_CLOSE should reach the peer");
        assert!(
            matches!(&res, Err(ConnectionError::ApplicationClosed(close)) if close.error_code == VarInt::from_u32(7)),
            "{res:?}"
        );

        drop((client_conn, server_conn));
        let (client_res, server_res) = join!(client.shutdown(), server.shutdown());
        client_res.unwrap();
        server_res.unwrap();
    });
}
