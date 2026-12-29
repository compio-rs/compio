use std::{
    io::{Cursor, ErrorKind, Write},
    pin::pin,
};

use compio_buf::{BufResult, IntoInner, IoBufExt, IoBufMutExt};
use compio_fs::{File, OpenOptions};
use compio_runtime::{
    FixedPool, FixedRef, FixedRefExt, Runtime,
    io::{AsyncReadFixed, AsyncReadFixedAt, AsyncWriteFixed, AsyncWriteFixedAt},
    register_pool,
};
use tempfile::NamedTempFile;

async fn file_with(data: &[u8]) -> (NamedTempFile, File) {
    let mut temp = NamedTempFile::new().unwrap();
    temp.write_all(data).unwrap();
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(temp.path())
        .await
        .unwrap();
    (temp, file)
}

#[compio_macros::test]
async fn positional_views_preserve_initialized_bytes_on_short_reads_and_eof() {
    register_pool(FixedPool::builder().count(1).build().unwrap()).unwrap();
    let (temp, mut file) = file_with(b"0123456789").await;
    let mut buf = FixedRef::get().await.unwrap();
    buf.extend_from_slice(b"ab").unwrap();
    let (n, view) = file
        .read_fixed_at(buf.uninit().slice(..3), 3)
        .await
        .unwrap();
    assert_eq!(n, 3);
    let buf = view.into_inner().into_inner();
    assert_eq!(&*buf, b"ab345");

    let (n, view) = file.write_fixed_at(buf.slice(1..4), 6).await.unwrap();
    assert_eq!(n, 3);
    let mut cursor = Cursor::new(&file);
    cursor.set_position(8);
    let (n, buf) = cursor.read_fixed(view.into_inner()).await.unwrap();
    assert_eq!(n, 2);
    assert_eq!(&*buf, b"49345");
    assert_eq!(cursor.position(), 10);
    let (n, buf) = cursor.read_fixed(buf).await.unwrap();
    assert_eq!(n, 0);
    assert_eq!(&*buf, b"49345");
    let (n, _) = cursor.write_fixed(buf.slice(..2)).await.unwrap();
    assert_eq!(n, 2);
    assert_eq!(cursor.position(), 12);
    assert_eq!(std::fs::read(temp.path()).unwrap(), b"012345b34949");
}

#[test]
fn stale_views_leave_the_file_and_cursor_unchanged() {
    let mut builder = Runtime::builder();
    builder.fixed_pool(FixedPool::builder().count(1));
    let owner = builder.build().unwrap();
    let mut buf = owner.try_fixed_buf().unwrap().unwrap();
    buf.extend_from_slice(b"held").unwrap();
    drop(owner);

    builder.build().unwrap().block_on(async {
        let local = FixedRef::get().await.unwrap();
        assert_eq!(local.index(), buf.index());
        let (temp, file) = file_with(b"file").await;
        let mut cursor = Cursor::new(file);
        cursor.set_position(1);
        let BufResult(err, view) = cursor.read_fixed(buf.uninit()).await;
        assert_eq!(err.unwrap_err().kind(), ErrorKind::InvalidInput);
        assert_eq!(cursor.position(), 1);
        let buf = view.into_inner();
        assert_eq!(&*buf, b"held");
        let BufResult(err, view) = cursor.write_fixed(buf.slice(1..3)).await;
        assert_eq!(err.unwrap_err().kind(), ErrorKind::InvalidInput);
        assert_eq!(cursor.position(), 1);
        assert_eq!(&*view, b"el");
        assert_eq!(std::fs::read(temp.path()).unwrap(), b"file");
    });
}

#[compio_macros::test]
async fn cancelled_pipe_read_releases_its_slot() {
    register_pool(FixedPool::builder().count(2).build().unwrap()).unwrap();
    #[cfg(unix)]
    let (mut rx, mut tx) = compio_fs::pipe::anonymous().await.unwrap();
    #[cfg(windows)]
    let (mut rx, mut tx) = {
        use compio_fs::named_pipe::{ClientOptions, ServerOptions};

        let name = format!(r"\\.\pipe\compio-fixed-{}", std::process::id());
        let server = ServerOptions::new().create(&name).unwrap();
        let client = ClientOptions::new().open(&name).await.unwrap();
        server.connect().await.unwrap();
        (client, server)
    };

    let mut src = FixedRef::get().await.unwrap();
    src.extend_from_slice(b"abcde").unwrap();
    let dst = FixedRef::get().await.unwrap();
    let index = dst.index();
    let mut reader = &rx;
    let (write, read) =
        futures_util::join!(tx.write_fixed(src.slice(1..4)), reader.read_fixed(dst));
    let (n, src) = write.unwrap();
    assert_eq!(n, 3);
    let (n, dst) = read.unwrap();
    assert_eq!(n, 3);
    assert_eq!(&*dst, b"bcd");

    let mut wait = pin!(FixedRef::get());
    {
        let mut read = pin!(rx.read_fixed(dst));
        assert!(futures_util::poll!(&mut read).is_pending());
        assert!(futures_util::poll!(&mut wait).is_pending());
    }
    drop(tx);
    rx.close().await.unwrap();
    let recycled = wait.await.unwrap();
    assert_eq!(recycled.index(), index);
    assert!(recycled.is_empty());
    assert_eq!(&*src, b"bcd");
}
