use std::{io, time::Duration};

use compio_io::{AsyncReadExt, AsyncWriteExt};
use compio_net::UdpSocket;
use compio_quic::{ClientConfig, Connection, Endpoint, RecvStream};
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
