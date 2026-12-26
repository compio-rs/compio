use std::{cell::Cell, net::Ipv6Addr, rc::Rc};

use compio_buf::{IntoInner, IoBufMutExt};
use compio_io::{
    AsyncReadManaged, AsyncReadMulti, AsyncWriteExt,
    ancillary::{AncillaryBuf, AsyncReadAncillaryManaged, ReturnFlags},
};
use compio_net::{TcpListener, TcpStream, UdpSocket, UnixListener, UnixStream};
use compio_runtime::{BufferPoolBuilder, StreamExt as _};
use futures_util::{StreamExt, TryStreamExt};

/// A task waiting on a multi stream is dropped with the runtime, so the stream
/// must not keep the runtime alive.
#[test]
fn test_udp_recv_msg_multi_dropped_with_runtime() {
    struct Sentinel(Rc<Cell<bool>>);

    impl Drop for Sentinel {
        fn drop(&mut self) {
            self.0.set(true);
        }
    }

    let dropped = Rc::new(Cell::new(false));
    let sentinel = Sentinel(dropped.clone());
    let rt = compio_runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let socket = UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
        compio_runtime::spawn(async move {
            let _sentinel = sentinel;
            let mut stream = std::pin::pin!(socket.recv_msg_multi(0));
            stream.next().await;
        })
        .detach();
        compio_runtime::yield_now().await;
    });
    drop(rt);
    assert!(dropped.get());
}

#[compio_macros::test]
async fn test_tcp_read_buffer_pool() {
    let listener = TcpListener::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();

    compio_runtime::spawn(async move {
        let mut stream = listener.accept().await.unwrap().0;
        stream.write_all(b"test").await.unwrap();
    })
    .detach();

    let mut stream = TcpStream::connect(addr).await.unwrap();

    assert_eq!(
        stream.read_managed(0).await.unwrap().unwrap().as_ref(),
        b"test"
    );
    let res = stream.read_managed(0).await;
    assert!(matches!(res, Ok(None)));
}

#[cfg_attr(windows, ignore)]
#[compio_macros::test]
async fn test_tcp_read_managed_with_ancillary() {
    let listener = TcpListener::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();

    compio_runtime::spawn(async move {
        let mut stream = listener.accept().await.unwrap().0;
        stream.write_all(b"test").await.unwrap();
    })
    .detach();

    let mut stream = TcpStream::connect(addr).await.unwrap();

    let (buffer, _control, flags) = stream
        .read_managed_with_ancillary(0, AncillaryBuf::<64>::new())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(buffer.as_ref(), b"test");
    assert_eq!(flags, ReturnFlags::empty());
}

#[compio_macros::test]
async fn test_udp_read_buffer_pool() {
    let listener = UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let connected = UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
    connected.connect(addr).await.unwrap();
    let addr = connected.local_addr().unwrap();

    compio_runtime::spawn(async move {
        listener.send_to(b"test", addr).await.unwrap();
    })
    .detach();

    assert_eq!(
        connected.recv_managed(0).await.unwrap().unwrap().as_ref(),
        b"test"
    );
}

#[compio_macros::test]
async fn test_udp_recv_from_buffer_pool() {
    let listener = UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
    let listener_addr = listener.local_addr().unwrap();
    let connected = UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
    let connected_addr = connected.local_addr().unwrap();

    compio_runtime::spawn(async move {
        connected.send_to(b"test", listener_addr).await.unwrap();
    })
    .detach();

    let (buffer, addr) = listener.recv_from_managed(0).await.unwrap().unwrap();
    assert_eq!(buffer.as_ref(), b"test");
    assert_eq!(addr, connected_addr);
}

#[compio_macros::test]
async fn test_udp_recv_msg_buffer_pool() {
    let listener = UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
    let listener_addr = listener.local_addr().unwrap();
    let connected = UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
    let connected_addr = connected.local_addr().unwrap();

    compio_runtime::spawn(async move {
        connected.send_to(b"test", listener_addr).await.unwrap();
    })
    .detach();

    let (buffer, _, addr, flags) = listener
        .recv_msg_managed(0, Vec::with_capacity(64))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(buffer.as_ref(), b"test");
    assert_eq!(addr, connected_addr);
    assert_eq!(flags, ReturnFlags::empty());
}

#[compio_macros::test]
async fn test_uds_recv_buffer_pool() {
    let dir = tempfile::Builder::new()
        .prefix("compio-uds-buffer-pool-tests")
        .tempdir()
        .unwrap();
    let sock_path = dir.path().join("connect.sock");

    let listener = UnixListener::bind(&sock_path).await.unwrap();

    compio_runtime::spawn(async move {
        let mut stream = listener.accept().await.unwrap().0;
        stream.write_all(b"test").await.unwrap();
    })
    .detach();

    let mut stream = UnixStream::connect(&sock_path).await.unwrap();

    assert_eq!(
        stream.read_managed(0).await.unwrap().unwrap().as_ref(),
        b"test"
    );
    assert!(matches!(stream.read_managed(0).await, Ok(None)));
}

#[cfg_attr(windows, ignore)]
#[compio_macros::test]
async fn test_uds_read_managed_with_ancillary() {
    let dir = tempfile::Builder::new()
        .prefix("compio-uds-anc-buf")
        .tempdir()
        .unwrap();
    let sock_path = dir.path().join("connect.sock");

    let listener = UnixListener::bind(&sock_path).await.unwrap();

    compio_runtime::spawn(async move {
        let mut stream = listener.accept().await.unwrap().0;
        stream.write_all(b"test").await.unwrap();
    })
    .detach();

    let mut stream = UnixStream::connect(&sock_path).await.unwrap();

    let (buffer, _control, flags) = stream
        .read_managed_with_ancillary(0, AncillaryBuf::<64>::new())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(buffer.as_ref(), b"test");
    assert_eq!(flags, ReturnFlags::empty());
}

#[compio_macros::test]
async fn test_tcp_recv_multi() {
    let listener = TcpListener::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();

    compio_runtime::spawn(async move {
        let mut stream = listener.accept().await.unwrap().0;
        stream.write_all(b"test").await.unwrap();
    })
    .detach();

    let mut stream = TcpStream::connect(addr).await.unwrap();

    let buffer = stream.read_multi(0).try_collect::<Vec<_>>().await.unwrap();
    assert_eq!(buffer.len(), 1);
    assert_eq!(&*buffer[0], b"test");
}

#[compio_macros::test]
async fn test_udp_recv_multi() {
    let listener = UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let connected = UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
    connected.connect(addr).await.unwrap();
    let addr = connected.local_addr().unwrap();

    compio_runtime::spawn(async move {
        listener.send_to(b"test", addr).await.unwrap();
    })
    .detach();

    let buffer = connected.recv_multi(0).next().await.unwrap().unwrap();
    assert_eq!(&*buffer, b"test");
}

#[compio_macros::test]
async fn test_udp_recv_from_multi() {
    let listener = UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
    let server_addr = listener.local_addr().unwrap();
    let connected = UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
    let addr = connected.local_addr().unwrap();

    compio_runtime::spawn(async move {
        listener.send_to(b"test", addr).await.unwrap();
    })
    .detach();

    let result = connected.recv_from_multi().next().await.unwrap().unwrap();
    assert_eq!(result.data(), b"test");
    assert_eq!(result.addr().and_then(|a| a.as_socket()), Some(server_addr));
}

#[compio_macros::test]
async fn test_udp_recv_msg_multi() {
    let listener = UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
    let server_addr = listener.local_addr().unwrap();
    let connected = UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
    let addr = connected.local_addr().unwrap();

    compio_runtime::spawn(async move {
        listener.send_to(b"test", addr).await.unwrap();
    })
    .detach();

    let result = connected.recv_msg_multi(64).next().await.unwrap().unwrap();
    assert_eq!(result.data(), b"test");
    assert_eq!(result.addr().and_then(|a| a.as_socket()), Some(server_addr));
    assert_eq!(result.flags(), ReturnFlags::empty());
}

#[compio_macros::test]
async fn test_udp_recv_msg_multi_queued() {
    let listener = UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
    let connected = UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
    let addr = connected.local_addr().unwrap();
    for i in 0..3u8 {
        listener.send_to(vec![i; 4], addr).await.unwrap();
    }

    // Messages received together come out in order, and in the same layout.
    let mut stream = std::pin::pin!(connected.recv_msg_multi(64));
    for i in 0..3u8 {
        let result = stream.next().await.unwrap().unwrap();
        assert_eq!(result.data(), [i; 4]);
        assert!(result.ancillary().is_empty());
        let buffer = result.into_inner();
        assert_eq!(&buffer[buffer.len() - 4..], [i; 4]);
    }
}

#[compio_macros::test]
async fn test_udp_recv_msg_multi_waits_for_buffer() {
    let rt = compio_runtime::Runtime::current();
    let pool = rt
        .create_buffer_pool(BufferPoolBuilder::new().count(1).buffer_len(512))
        .unwrap();
    let listener = UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
    let connected = UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
    let addr = connected.local_addr().unwrap();
    for i in 0..2u8 {
        listener.send_to(vec![i; 4], addr).await.unwrap();
    }

    let mut stream = std::pin::pin!(connected.recv_msg_multi(0).with_buffer_pool(pool.clone()));
    let first = stream.next().await.unwrap().unwrap();
    assert_eq!(first.data(), [0; 4]);
    // The only buffer is held, so the stream waits instead of failing.
    assert!(futures_util::poll!(stream.next()).is_pending());
    drop(first);
    let second = stream.next().await.unwrap().unwrap();
    assert_eq!(second.data(), [1; 4]);
}

#[compio_macros::test]
async fn test_udp_recv_msg_multi_cancel_while_waiting_for_buffer() {
    let rt = compio_runtime::Runtime::current();
    let pool = rt
        .create_buffer_pool(BufferPoolBuilder::new().count(1).buffer_len(512))
        .unwrap();
    let listener = UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
    let connected = UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
    let addr = connected.local_addr().unwrap();
    for i in 0..2u8 {
        listener.send_to(vec![i; 4], addr).await.unwrap();
    }

    let token = compio_runtime::CancelToken::new();
    let mut stream = std::pin::pin!(
        connected
            .recv_msg_multi(0)
            .with_buffer_pool(pool.clone())
            .with_cancel(token.clone())
    );
    let first = stream.next().await.unwrap().unwrap();
    assert!(futures_util::poll!(stream.next()).is_pending());
    // Cancelling ends the wait while the buffer is still held.
    token.cancel();
    assert!(stream.next().await.is_none());
    drop(first);
}

#[compio_macros::test(with_proactor(buffer_pool_buffer_len = 256))]
async fn test_udp_recv_msg_multi_truncated_datagram() {
    let listener = UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
    let server_addr = listener.local_addr().unwrap();
    let connected = UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
    let addr = connected.local_addr().unwrap();

    compio_runtime::spawn(async move {
        listener.send_to(vec![0; 1024], addr).await.unwrap();
    })
    .detach();

    let result = connected.recv_msg_multi(64).next().await.unwrap().unwrap();
    assert_eq!(result.addr().and_then(|a| a.as_socket()), Some(server_addr));
    assert!(result.flags().contains(ReturnFlags::TRUNC));
}

#[compio_macros::test]
async fn test_udp_recv_multi_selected_pool() {
    let rt = compio_runtime::Runtime::current();
    let pool = rt
        .create_buffer_pool(BufferPoolBuilder::new().count(2).buffer_len(16))
        .unwrap();
    let listener = UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
    let connected = UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
    let addr = connected.local_addr().unwrap();

    compio_runtime::spawn(async move {
        listener.send_to(vec![1; 8], addr).await.unwrap();
    })
    .detach();

    let mut buffer = connected
        .recv_multi(0)
        .with_buffer_pool(pool.clone())
        .next()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&*buffer, &[1; 8]);
    // A buffer of the selected pool, not of the 8 KiB default one.
    assert_eq!(buffer.buf_capacity(), 16);
    drop(buffer);
    rt.release_buffer_pool(&pool).unwrap();
}

#[compio_macros::test]
async fn test_udp_recv_msg_multi_cancel() {
    let socket = UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
    let token = compio_runtime::CancelToken::new();
    let mut stream = std::pin::pin!(socket.recv_msg_multi(64).with_cancel(token.clone()));
    assert!(futures_util::poll!(stream.next()).is_pending());
    token.cancel();
    assert!(stream.next().await.is_none());
}

#[compio_macros::test]
async fn test_udp_recv_multi_released_pool() {
    let rt = compio_runtime::Runtime::current();
    let pool = rt.create_buffer_pool(&BufferPoolBuilder::new()).unwrap();
    let socket = UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
    let mut stream = std::pin::pin!(socket.recv_multi(0).with_buffer_pool(pool.clone()));
    assert!(futures_util::poll!(stream.next()).is_pending());

    rt.release_buffer_pool(&pool).unwrap();
    assert!(matches!(stream.next().await, Some(Err(_))));
    assert_eq!(
        rt.release_buffer_pool(&rt.buffer_pool().unwrap())
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::InvalidInput
    );
}

#[compio_macros::test]
async fn test_udp_recv_msg_multi_released_pool() {
    let rt = compio_runtime::Runtime::current();
    let pool = rt.create_buffer_pool(&BufferPoolBuilder::new()).unwrap();
    let listener = UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
    let connected = UdpSocket::bind((Ipv6Addr::LOCALHOST, 0)).await.unwrap();
    let addr = connected.local_addr().unwrap();
    listener.send_to(vec![1; 4], addr).await.unwrap();

    let mut stream = std::pin::pin!(connected.recv_msg_multi(0).with_buffer_pool(pool.clone()));
    let first = stream.next().await.unwrap().unwrap();
    assert_eq!(first.data(), [1; 4]);
    drop(first);
    // Released after a short batch, the next poll must not wait on the socket.
    rt.release_buffer_pool(&pool).unwrap();
    assert!(matches!(stream.next().await, Some(Err(_))));
}

#[compio_macros::test]
async fn test_uds_recv_multi() {
    let dir = tempfile::Builder::new()
        .prefix("compio-uds-recv-multi-tests")
        .tempdir()
        .unwrap();
    let sock_path = dir.path().join("connect.sock");

    let listener = UnixListener::bind(&sock_path).await.unwrap();

    compio_runtime::spawn(async move {
        let mut stream = listener.accept().await.unwrap().0;
        stream.write_all(b"test").await.unwrap();
    })
    .detach();

    let mut stream = UnixStream::connect(&sock_path).await.unwrap();

    let buffer = stream.read_multi(0).try_collect::<Vec<_>>().await.unwrap();
    assert_eq!(buffer.len(), 1);
    assert_eq!(&*buffer[0], b"test");
}
