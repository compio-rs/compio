use std::time::Duration;

use compio_quic::{ConnectionError, Endpoint, TransportConfig, VarInt};
use compio_runtime::time::timeout;

mod common;
use common::{config_pair, subscribe};

/// Giving up on `Connection::closed()` must not stop the connection: a
/// later `close()` still reaches the peer.
#[compio_macros::test]
async fn dropping_closed_keeps_the_connection_running() {
    let _guard = subscribe();

    let mut transport = TransportConfig::default();
    transport.max_idle_timeout(Some(VarInt::from_u32(5_000).into()));
    let (server_config, client_config) = config_pair(Some(transport));

    let server = Endpoint::server("127.0.0.1:0", server_config)
        .await
        .unwrap();
    let server_addr = server.local_addr().unwrap();
    let client = Endpoint::client("127.0.0.1:0").await.unwrap();

    let (server_conn, client_conn) = futures_util::join!(
        async { server.wait_incoming().await.unwrap().await.unwrap() },
        async {
            client
                .connect(server_addr, "localhost", Some(client_config))
                .unwrap()
                .await
                .unwrap()
        },
    );

    // Wait for the connection to close, but give up after a moment.
    assert!(
        timeout(Duration::from_millis(50), server_conn.closed())
            .await
            .is_err()
    );

    // The server closes the connection; the client should see it at once.
    server_conn.close(VarInt::from_u32(7), b"bye");
    let reason = timeout(Duration::from_secs(2), client_conn.closed())
        .await
        .expect("the client never saw the server's close");
    match reason {
        ConnectionError::ApplicationClosed(close) => {
            assert_eq!(close.error_code, VarInt::from_u32(7))
        }
        e => panic!("unexpected close reason: {e:?}"),
    }
}
