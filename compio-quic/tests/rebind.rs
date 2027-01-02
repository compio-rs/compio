use std::{io, time::Duration};

use compio_io::{AsyncReadExt, AsyncWriteExt};
use compio_net::UdpSocket;
use compio_quic::{
    ClientConfig, Connection, ConnectionError, Endpoint, EndpointConfig, RecvStream,
    TransportConfig, VarInt,
};
use compio_runtime::time::{sleep, timeout};
use futures_util::join;

mod common;
use common::{config_pair, subscribe};

async fn expect_read<const N: usize>(recv: &mut RecvStream, expected: &[u8; N]) {
    let ((), buf) = recv.read_exact([0u8; N]).await.unwrap();
    assert_eq!(&buf, expected);
}

async fn connected(
    server: &Endpoint,
    client: &Endpoint,
    client_config: ClientConfig,
) -> (Connection, Connection) {
    let server_addr = server.local_addr().unwrap();
    join!(
        async { server.wait_incoming().await.unwrap().await.unwrap() },
        async {
            client
                .connect(server_addr, "localhost", Some(client_config))
                .unwrap()
                .await
                .unwrap()
        },
    )
}

#[compio_macros::test]
async fn rebind_keeps_bidi_stream_alive() {
    let _guard = subscribe();
    let (server_config, client_config) = config_pair(None);
    let server = Endpoint::server("127.0.0.1:0", server_config)
        .await
        .unwrap();
    let client = Endpoint::client("127.0.0.1:0").await.unwrap();
    let old_client_addr = client.local_addr().unwrap();

    let (server_conn, client_conn) = connected(&server, &client, client_config).await;
    assert_eq!(server_conn.remote_address(), old_client_addr);

    let (mut send, mut recv) = client_conn.open_bi_wait().await.unwrap();
    send.write_all(b"before").await.unwrap();
    let (mut server_send, mut server_recv) = server_conn.accept_bi().await.unwrap();
    expect_read(&mut server_recv, b"before").await;
    server_send.write_all(b"reply-before").await.unwrap();
    expect_read(&mut recv, b"reply-before").await;

    let new_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let new_client_addr = new_socket.local_addr().unwrap();
    assert_ne!(new_client_addr, old_client_addr);
    client.rebind(new_socket).unwrap();
    assert_eq!(client.local_addr().unwrap(), new_client_addr);

    // Continue the stream opened before the switch, in both directions.
    send.write_all(b"after").await.unwrap();
    expect_read(&mut server_recv, b"after").await;
    assert_eq!(server_conn.remote_address(), new_client_addr);

    server_send.write_all(b"reply-after").await.unwrap();
    expect_read(&mut recv, b"reply-after").await;
    assert_eq!(server_conn.remote_address(), new_client_addr);

    // No operation uses the old socket anymore, so its address must be free.
    timeout(Duration::from_secs(5), async {
        loop {
            match UdpSocket::bind(old_client_addr).await {
                Ok(socket) => {
                    drop(socket);
                    break;
                }
                Err(_) => sleep(Duration::from_millis(10)).await,
            }
        }
    })
    .await
    .expect("the old socket was not closed after the rebind");

    drop((send, recv, server_send, server_recv));
    drop((client_conn, server_conn));
    client.shutdown().await.unwrap();
    server.shutdown().await.unwrap();
}

/// `local_address_changed()` makes every live connection probe the new path
/// immediately, without waiting for application data.
#[compio_macros::test]
async fn rebind_probes_new_path_for_every_connection() {
    let _guard = subscribe();
    let (server_config, client_config) = config_pair(None);
    let server = Endpoint::server("127.0.0.1:0", server_config)
        .await
        .unwrap();
    let client = Endpoint::client("127.0.0.1:0").await.unwrap();
    let old_client_addr = client.local_addr().unwrap();

    let connecting1 = client
        .connect(
            server.local_addr().unwrap(),
            "localhost",
            Some(client_config.clone()),
        )
        .unwrap();
    let connecting2 = client
        .connect(
            server.local_addr().unwrap(),
            "localhost",
            Some(client_config),
        )
        .unwrap();
    let (server_conn1, server_conn2, client_conn1, client_conn2) = join!(
        async { server.wait_incoming().await.unwrap().await.unwrap() },
        async { server.wait_incoming().await.unwrap().await.unwrap() },
        async { connecting1.await.unwrap() },
        async { connecting2.await.unwrap() },
    );
    assert_eq!(server_conn1.remote_address(), old_client_addr);
    assert_eq!(server_conn2.remote_address(), old_client_addr);

    let new_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let new_client_addr = new_socket.local_addr().unwrap();
    client.rebind(new_socket).unwrap();

    timeout(Duration::from_secs(5), async {
        while server_conn1.remote_address() != new_client_addr
            || server_conn2.remote_address() != new_client_addr
        {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the server did not observe both connections migrating");

    let mut send1 = client_conn1.open_uni().unwrap();
    let mut send2 = client_conn2.open_uni().unwrap();
    send1.write_all(b"one").await.unwrap();
    send1.finish().unwrap();
    send2.write_all(b"two").await.unwrap();
    send2.finish().unwrap();

    let mut recv1 = server_conn1.accept_uni().await.unwrap();
    let mut recv2 = server_conn2.accept_uni().await.unwrap();
    let (_, buf1) = recv1.read_to_end(vec![]).await.unwrap();
    let (_, buf2) = recv2.read_to_end(vec![]).await.unwrap();
    assert!(
        (buf1.as_slice() == b"one" && buf2.as_slice() == b"two")
            || (buf1.as_slice() == b"two" && buf2.as_slice() == b"one"),
        "unexpected stream payloads: {buf1:?}, {buf2:?}"
    );

    drop((send1, send2, recv1, recv2));
    drop((client_conn1, client_conn2, server_conn1, server_conn2));
    client.shutdown().await.unwrap();
    server.shutdown().await.unwrap();
}

#[compio_macros::test]
async fn rebind_rejects_address_family_mismatch() {
    let _guard = subscribe();
    let (server_config, client_config) = config_pair(None);
    let server = Endpoint::server("127.0.0.1:0", server_config)
        .await
        .unwrap();
    let client = Endpoint::client("127.0.0.1:0").await.unwrap();
    let old_client_addr = client.local_addr().unwrap();

    let (server_conn, client_conn) = connected(&server, &client, client_config).await;

    let v6_socket = UdpSocket::bind("[::1]:0").await.unwrap();
    let err = client.rebind(v6_socket).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    // The failed rebind must leave the endpoint and its connection on the old
    // socket.
    assert_eq!(client.local_addr().unwrap(), old_client_addr);

    let mut send = client_conn.open_uni().unwrap();
    send.write_all(b"still-ok").await.unwrap();
    send.finish().unwrap();
    let mut recv = server_conn.accept_uni().await.unwrap();
    let (_, buf) = recv.read_to_end(vec![]).await.unwrap();
    assert_eq!(buf, b"still-ok");
    assert_eq!(server_conn.remote_address(), old_client_addr);

    drop((send, recv));
    drop((client_conn, server_conn));
    client.shutdown().await.unwrap();
    server.shutdown().await.unwrap();
}

/// Polls until nothing holds `addr` anymore.
async fn wait_unbound(addr: std::net::SocketAddr) {
    timeout(Duration::from_secs(5), async {
        while UdpSocket::bind(addr).await.is_err() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the old socket was not closed after the rebind");
}

#[compio_macros::test]
async fn rebind_ipv6() {
    let _guard = subscribe();
    let (server_config, client_config) = config_pair(None);
    let server = Endpoint::server("[::1]:0", server_config).await.unwrap();
    let client = Endpoint::client("[::1]:0").await.unwrap();

    let (server_conn, client_conn) = connected(&server, &client, client_config).await;

    let new_socket = UdpSocket::bind("[::1]:0").await.unwrap();
    let new_client_addr = new_socket.local_addr().unwrap();
    client.rebind(new_socket).unwrap();

    let mut send = client_conn.open_uni().unwrap();
    send.write_all(b"v6").await.unwrap();
    send.finish().unwrap();
    let mut recv = server_conn.accept_uni().await.unwrap();
    let (_, buf) = recv.read_to_end(vec![]).await.unwrap();
    assert_eq!(buf, b"v6");
    assert_eq!(server_conn.remote_address(), new_client_addr);

    drop((send, recv, client_conn, server_conn));
    client.shutdown().await.unwrap();
    server.shutdown().await.unwrap();
}

fn bind_v6(only_v6: bool) -> UdpSocket {
    let socket = socket2::Socket::new(
        socket2::Domain::IPV6,
        socket2::Type::DGRAM,
        Some(socket2::Protocol::UDP),
    )
    .unwrap();
    socket.set_only_v6(only_v6).unwrap();
    socket
        .bind(&"[::]:0".parse::<std::net::SocketAddr>().unwrap().into())
        .unwrap();
    UdpSocket::from_std(socket.into()).unwrap()
}

/// A dual-stack endpoint may reach IPv4 peers, which a v6-only socket cannot.
#[compio_macros::test]
async fn rebind_rejects_dual_stack_to_v6_only() {
    let _guard = subscribe();
    let (server_config, client_config) = config_pair(None);
    let server = Endpoint::server("127.0.0.1:0", server_config)
        .await
        .unwrap();
    let client = Endpoint::new(bind_v6(false), EndpointConfig::default(), None, None).unwrap();
    let old_client_addr = client.local_addr().unwrap();

    let (server_conn, client_conn) = connected(&server, &client, client_config).await;

    let err = client.rebind(bind_v6(true)).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    assert_eq!(client.local_addr().unwrap(), old_client_addr);

    // Another dual-stack socket keeps the IPv4 peer reachable.
    client.rebind(bind_v6(false)).unwrap();
    let mut send = client_conn.open_uni().unwrap();
    send.write_all(b"mapped").await.unwrap();
    send.finish().unwrap();
    let mut recv = server_conn.accept_uni().await.unwrap();
    let (_, buf) = recv.read_to_end(vec![]).await.unwrap();
    assert_eq!(buf, b"mapped");

    drop((send, recv, client_conn, server_conn));
    client.shutdown().await.unwrap();
    server.shutdown().await.unwrap();
}

/// A v6-only socket may be replaced by a dual-stack one.
#[compio_macros::test]
async fn rebind_allows_v6_only_to_dual_stack() {
    let _guard = subscribe();
    let client = Endpoint::new(bind_v6(true), EndpointConfig::default(), None, None).unwrap();
    client.rebind(bind_v6(false)).unwrap();
    client.shutdown().await.unwrap();
}

#[compio_macros::test]
async fn rebind_rejected_while_shutting_down() {
    let _guard = subscribe();
    let (server_config, client_config) = config_pair(None);
    let server = Endpoint::server("127.0.0.1:0", server_config)
        .await
        .unwrap();
    let client = Endpoint::client("127.0.0.1:0").await.unwrap();
    let (server_conn, client_conn) = connected(&server, &client, client_config).await;

    // The live connection keeps `shutdown` pending.
    let other = client.clone();
    let shutdown = compio_runtime::spawn(client.shutdown());
    sleep(Duration::from_millis(50)).await;

    let new_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let err = other.rebind(new_socket).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::NotConnected);

    drop(other);
    client_conn.close(0u32.into(), b"");
    drop((client_conn, server_conn));
    timeout(Duration::from_secs(5), shutdown)
        .await
        .expect("shutdown did not finish")
        .unwrap()
        .unwrap();
    server.shutdown().await.unwrap();
}

/// Before the driver ever runs, rebinding just swaps the socket, and the old
/// one is closed right away.
#[compio_macros::test]
async fn rebind_before_any_connection_closes_old_socket() {
    let _guard = subscribe();
    let client = Endpoint::client("127.0.0.1:0").await.unwrap();
    let old_addr = client.local_addr().unwrap();
    for _ in 0..3 {
        client
            .rebind(UdpSocket::bind("127.0.0.1:0").await.unwrap())
            .unwrap();
    }
    wait_unbound(old_addr).await;
    client.shutdown().await.unwrap();
}

/// Servers cannot migrate (RFC 9000 §9): the client keeps sending to the old
/// address, whose socket is now closed, so the connection times out.
#[compio_macros::test]
async fn server_rebind_loses_connections() {
    let _guard = subscribe();
    let mut transport = TransportConfig::default();
    transport.max_idle_timeout(Some(VarInt::from_u32(1_000).into()));
    let (server_config, client_config) = config_pair(Some(transport));
    let server = Endpoint::server("127.0.0.1:0", server_config)
        .await
        .unwrap();
    let client = Endpoint::client("127.0.0.1:0").await.unwrap();
    let (server_conn, client_conn) = connected(&server, &client, client_config).await;

    server
        .rebind(UdpSocket::bind("127.0.0.1:0").await.unwrap())
        .unwrap();

    let mut send = client_conn.open_uni().unwrap();
    let _ = send.write_all(b"lost").await;
    let err = timeout(Duration::from_secs(5), client_conn.closed())
        .await
        .expect("the client connection did not time out");
    assert_eq!(err, ConnectionError::TimedOut);

    drop((send, client_conn, server_conn));
    client.shutdown().await.unwrap();
    server.shutdown().await.unwrap();
}

/// A server that forbids migration drops the client's packets from the new
/// address. It keeps sending to the old one, which the client still reads
/// from, but its acks never arrive, so the connection is lost.
#[compio_macros::test]
async fn rebind_against_server_disabling_migration() {
    let _guard = subscribe();
    let mut transport = TransportConfig::default();
    transport.max_idle_timeout(Some(VarInt::from_u32(1_000).into()));
    let (mut server_config, client_config) = config_pair(Some(transport));
    server_config.migration(false);
    let server = Endpoint::server("127.0.0.1:0", server_config)
        .await
        .unwrap();
    let client = Endpoint::client("127.0.0.1:0").await.unwrap();
    let old_client_addr = client.local_addr().unwrap();
    let (server_conn, client_conn) = connected(&server, &client, client_config).await;

    client
        .rebind(UdpSocket::bind("127.0.0.1:0").await.unwrap())
        .unwrap();

    // Only the old socket can receive this.
    let mut send = server_conn.open_uni().unwrap();
    send.write_all(b"old-path").await.unwrap();
    send.finish().unwrap();
    let mut recv = timeout(Duration::from_secs(5), client_conn.accept_uni())
        .await
        .expect("the old socket stopped receiving after the rebind")
        .unwrap();
    let (_, buf) = recv.read_to_end(vec![]).await.unwrap();
    assert_eq!(buf, b"old-path");
    assert_eq!(server_conn.remote_address(), old_client_addr);

    // The server either times out and answers with a stateless reset, or the
    // client times out first.
    let err = timeout(Duration::from_secs(5), client_conn.closed())
        .await
        .expect("the client connection was not lost");
    assert!(
        matches!(err, ConnectionError::TimedOut | ConnectionError::Reset),
        "unexpected error: {err:?}"
    );

    drop((send, recv, client_conn, server_conn));
    client.shutdown().await.unwrap();
    server.shutdown().await.unwrap();
}

/// Datagrams sent to the old address before the peer notices the migration
/// still arrive, as in quinn.
#[compio_macros::test]
async fn rebind_keeps_receiving_on_old_socket() {
    let _guard = subscribe();
    let (server_config, client_config) = config_pair(None);
    let server = Endpoint::server("127.0.0.1:0", server_config)
        .await
        .unwrap();
    let client = Endpoint::client("127.0.0.1:0").await.unwrap();
    let old_client_addr = client.local_addr().unwrap();
    let (server_conn, client_conn) = connected(&server, &client, client_config).await;

    let new_socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let new_client_addr = new_socket.local_addr().unwrap();
    client.rebind(new_socket).unwrap();

    // The old address is still held while no connection packet has arrived
    // on the new socket...
    assert!(UdpSocket::bind(old_client_addr).await.is_err());

    // ...and released once one has.
    let mut send = client_conn.open_uni().unwrap();
    send.write_all(b"new-path").await.unwrap();
    send.finish().unwrap();
    let mut recv = server_conn.accept_uni().await.unwrap();
    let (_, buf) = recv.read_to_end(vec![]).await.unwrap();
    assert_eq!(buf, b"new-path");
    assert_eq!(server_conn.remote_address(), new_client_addr);
    wait_unbound(old_client_addr).await;

    drop((send, recv, client_conn, server_conn));
    client.shutdown().await.unwrap();
    server.shutdown().await.unwrap();
}
