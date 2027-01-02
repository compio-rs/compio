use std::io::prelude::*;

use compio_fs::{File, OpenOptions};
use compio_io::{AsyncReadAtExt, AsyncReadExt, AsyncWriteAt, AsyncWriteAtExt};
use futures_util::StreamExt;
use tempfile::NamedTempFile;

async fn setlen_run(file: &File, size: u64) {
    file.set_len(size).await.unwrap();
    // For predictability. Give the uring just enough time to ensure that it's
    // completed
    compio_runtime::time::sleep(std::time::Duration::from_millis(0)).await;

    let meta = file.metadata().await.unwrap();
    assert_eq!(size, meta.len());
}

#[compio_macros::test]
async fn iouring_setlen_non_fixed() {
    let tempfile = tempfile();
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(tempfile.path())
        .await
        .unwrap();
    setlen_run(&file, 5).await;

    setlen_run(&file, 0).await;
}

#[compio_macros::test]
async fn metadata() {
    let meta = compio_fs::metadata("Cargo.toml").await.unwrap();
    assert!(meta.is_file());
    let size = meta.len();

    let file = File::open("Cargo.toml").await.unwrap();
    let meta = file.metadata().await.unwrap();
    assert!(meta.is_file());
    assert_eq!(size, meta.len());

    let std_meta = std::fs::metadata("Cargo.toml").unwrap();
    assert_eq!(size, std_meta.len());

    // `created()` must report the birth time and `ctime()` the inode change
    // time, matching std's semantics.
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;

        assert_eq!(std_meta.ctime(), meta.ctime());
        assert_eq!(std_meta.ctime_nsec(), meta.ctime_nsec());

        if let Ok(std_created) = std_meta.created() {
            assert_eq!(std_created, meta.created().unwrap());
        }
    }
}

#[cfg(target_os = "linux")]
#[compio_macros::test]
async fn metadata_pre_epoch() {
    use std::{
        os::unix::fs::MetadataExt,
        time::{Duration, UNIX_EPOCH},
    };

    let file = tempfile();
    let accessed = UNIX_EPOCH - Duration::from_secs(315_619_200);
    let modified = UNIX_EPOCH - Duration::from_nanos(500_000_000);
    file.as_file()
        .set_times(
            std::fs::FileTimes::new()
                .set_accessed(accessed)
                .set_modified(modified),
        )
        .unwrap();

    let meta = compio_fs::metadata(file.path()).await.unwrap();
    assert_eq!(meta.accessed().unwrap(), accessed);
    assert_eq!(meta.modified().unwrap(), modified);
    assert_eq!(meta.atime(), -315_619_200);
    assert_eq!(meta.mtime(), -1);
    assert_eq!(meta.mtime_nsec(), 500_000_000);
}

#[compio_macros::test]
async fn file_stream() {
    let mut tempfile = tempfile();
    tempfile.write_all(HELLO).unwrap();

    let file = File::open(tempfile.path()).await.unwrap();
    let cursor = std::io::Cursor::new(file);
    let mut file = cursor.read_only().bytes();
    let mut s = String::new();
    while let Some(result) = file.next().await {
        let chunk = result.unwrap();
        s.push_str(str::from_utf8(&chunk).unwrap());
    }
    assert_eq!(s, String::from_utf8_lossy(HELLO));
}

const HELLO: &[u8] = b"hello world...";

async fn read_hello(file: &File) {
    let buf = Vec::with_capacity(1024);
    let (n, buf) = file.read_to_end_at(buf, 0).await.unwrap();

    assert_eq!(n, HELLO.len());
    assert_eq!(&buf, HELLO);
}

#[compio_macros::test]
async fn basic_read() {
    let mut tempfile = tempfile();
    tempfile.write_all(HELLO).unwrap();

    let file = File::open(tempfile.path()).await.unwrap();
    read_hello(&file).await;
}

#[compio_macros::test]
async fn basic_write() {
    let tempfile = tempfile();

    let mut file = File::create(tempfile.path()).await.unwrap();

    file.write_all_at(HELLO, 0).await.0.unwrap();
    file.sync_all().await.unwrap();

    let file = std::fs::read(tempfile.path()).unwrap();
    assert_eq!(file, HELLO);
}

#[compio_macros::test]
async fn writev() {
    let tempfile = tempfile();

    let mut file = File::create(tempfile.path()).await.unwrap();

    let (write, _) = file.write_vectored_at([HELLO, HELLO], 0).await.unwrap();
    assert!(write > 0);
}

#[compio_macros::test]
async fn cancel_read() {
    let mut tempfile = tempfile();
    tempfile.write_all(HELLO).unwrap();

    let file = File::open(tempfile.path()).await.unwrap();

    // Poll the future once, then cancel it
    poll_once(async { read_hello(&file).await }).await;

    read_hello(&file).await;
}

#[cfg(unix)]
#[compio_macros::test]
async fn timeout_read() {
    use std::time::Duration;

    use compio_fs::pipe::anonymous;
    use compio_io::AsyncReadExt;
    use compio_runtime::time::timeout;

    let (mut rx, _) = anonymous().await.unwrap();

    // Read a file with timeout.
    let _ = timeout(Duration::from_nanos(1), async move {
        rx.read_to_string(String::new()).await
    })
    .await
    .unwrap_err();
}

#[cfg(target_os = "linux")]
#[compio_macros::test]
async fn async_fd_file_position() {
    use compio_driver::DriverType;
    use compio_io::{AsyncWrite, AsyncWriteExt};
    use compio_runtime::{Runtime, fd::AsyncFd};

    if Runtime::with_current(|r| r.driver_type()) != DriverType::IoUring {
        return;
    }

    let mut input = tempfile();
    input.write_all(b"abcdefgh").unwrap();

    let mut fd = AsyncFd::new(std::fs::File::open(input.path()).unwrap()).unwrap();
    let ((), first) = fd.read_exact(Vec::with_capacity(2)).await.unwrap();
    let ((), second) = fd.read_exact(Vec::with_capacity(2)).await.unwrap();
    assert_eq!(first, b"ab");
    assert_eq!(second, b"cd");

    let output = tempfile();
    let mut fd = AsyncFd::new(std::fs::File::create(output.path()).unwrap()).unwrap();
    fd.write_all("first line\n").await.unwrap();
    fd.write_all("second\n").await.unwrap();
    fd.write_vectored(["third", "\n"]).await.unwrap();
    assert_eq!(
        std::fs::read(output.path()).unwrap(),
        b"first line\nsecond\nthird\n"
    );
}

#[cfg(unix)]
#[compio_macros::test]
async fn read_vectored_at_into_capacity() {
    use compio_io::AsyncReadAt;

    let mut input = tempfile();
    input.write_all(b"abcdefgh").unwrap();

    let file = File::open(input.path()).await.unwrap();
    let (n, bufs) = file
        .read_vectored_at([Vec::with_capacity(2), Vec::with_capacity(2)], 2)
        .await
        .unwrap();
    assert_eq!(n, 4);
    assert_eq!(bufs, [b"cd", b"ef"]);
}

#[cfg(unix)]
#[compio_macros::test]
async fn pipe_read_vectored_into_capacity() {
    use compio_fs::pipe::anonymous;
    use compio_io::{AsyncRead, AsyncWriteExt};

    let (mut rx, mut tx) = anonymous().await.unwrap();
    tx.write_all("abcd").await.unwrap();

    let (n, bufs) = rx
        .read_vectored([Vec::with_capacity(2), Vec::with_capacity(2)])
        .await
        .unwrap();
    assert_eq!(n, 4);
    assert_eq!(bufs, [b"ab", b"cd"]);
}

#[compio_macros::test]
async fn drop_open() {
    let tempfile = tempfile();
    let _ = File::create(tempfile.path()).await;

    // Do something else
    let mut file = File::create(tempfile.path()).await.unwrap();

    file.write_all_at(HELLO, 0).await.0.unwrap();

    let file = std::fs::read(tempfile.path()).unwrap();
    assert_eq!(file, HELLO);
}

#[cfg(windows)]
#[compio_macros::test]
async fn hidden_file_truncation() {
    let tmpdir = tempfile::tempdir().unwrap();
    let path = tmpdir.path().join("hidden_file.txt");

    // Create a hidden file.
    const FILE_ATTRIBUTE_HIDDEN: u32 = 2;
    let mut file = compio_fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .attributes(FILE_ATTRIBUTE_HIDDEN)
        .open(&path)
        .await
        .unwrap();
    file.write_all_at("hidden world!", 0).await.unwrap();
    file.close().await.unwrap();

    // Create a new file by truncating the existing one.
    let file = File::create(&path).await.unwrap();
    let metadata = file.metadata().await.unwrap();
    assert_eq!(metadata.len(), 0);
}

fn tempfile() -> NamedTempFile {
    NamedTempFile::new().unwrap()
}

async fn poll_once(future: impl std::future::Future) {
    use std::{future::poll_fn, pin::pin, task::Poll};

    let mut future = pin!(future);

    poll_fn(|cx| {
        let _ = future.as_mut().poll(cx);
        Poll::Ready(())
    })
    .await;
}
