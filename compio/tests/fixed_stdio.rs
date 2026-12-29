#![cfg(all(feature = "fs", feature = "process"))]

use std::{env, io::ErrorKind, process::Stdio};

use compio::{
    BufResult,
    buf::{IntoInner, IoBufExt, IoBufMutExt},
    fs,
    io::{AsyncReadFixed, AsyncWriteFixed},
    process::Command,
    runtime::{FixedPool, FixedRef, FixedRefExt, Runtime},
};

const CHILD: &str = "COMPIO_FIXED_STDIO_CHILD";

#[test]
fn fixed_stdio() {
    let mut builder = Runtime::builder();
    builder.fixed_pool(FixedPool::builder().count(2));
    let mut stale = builder.build().unwrap().try_fixed_buf().unwrap().unwrap();
    stale.extend_from_slice(b"stale").unwrap();

    let runtime = builder.build().unwrap();
    if env::var_os(CHILD).is_some() {
        runtime.block_on(redirected_stdio(stale));
    } else {
        runtime.block_on(child_pipes(stale));
    }
}

async fn redirected_stdio(stale: FixedRef) {
    let mut input = fs::stdin();
    let mut out = fs::stdout();
    let mut err = fs::stderr();

    // A rejected read must not consume the parent's input, even on a blocking
    // handle.
    let BufResult(res, tail) = (&input).read_fixed(stale.uninit()).await;
    assert_eq!(res.unwrap_err().kind(), ErrorKind::InvalidInput);
    let BufResult(res, stale) = (&out).write_fixed(tail.into_inner()).await;
    assert_eq!(res.unwrap_err().kind(), ErrorKind::InvalidInput);
    let BufResult(res, stale) = (&err).write_fixed(stale).await;
    assert_eq!(res.unwrap_err().kind(), ErrorKind::InvalidInput);
    assert_eq!(&*stale, b"stale");

    let mut buf = FixedRef::get().await.unwrap();
    buf.extend_from_slice(b"out").unwrap();
    let (n, tail) = input.read_fixed(buf.uninit()).await.unwrap();
    assert_eq!(n, 7);
    let buf = tail.into_inner();
    assert_eq!(&*buf, b"out:fixed\n");
    let (n, mut buf) = out.write_fixed(buf).await.unwrap();
    assert_eq!(n, 10);
    buf[..3].copy_from_slice(b"err");
    let (n, _) = err.write_fixed(buf).await.unwrap();
    assert_eq!(n, 10);
}

async fn read_pipe(mut reader: impl AsyncReadFixed) -> FixedRef {
    let mut buf = FixedRef::get().await.unwrap();
    loop {
        let (n, tail) = reader.read_fixed(buf.uninit()).await.unwrap();
        buf = tail.into_inner();
        if n == 0 {
            return buf;
        }
    }
}

async fn child_pipes(stale: FixedRef) {
    // Run this test in a subprocess so no other test shares redirected stdio.
    let mut child = Command::new(env::current_exe().unwrap())
        .args(["--exact", "fixed_stdio", "--quiet"])
        .env(CHILD, "1")
        .stdin(Stdio::piped())
        .unwrap()
        .stdout(Stdio::piped())
        .unwrap()
        .stderr(Stdio::piped())
        .unwrap()
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let out = child.stdout.take().unwrap();
    let mut err = child.stderr.take().unwrap();
    let BufResult(res, stale) = (&input).write_fixed(stale).await;
    assert_eq!(res.unwrap_err().kind(), ErrorKind::InvalidInput);
    let mut buf = FixedRef::get().await.unwrap();
    buf.extend_from_slice(b"<:fixed\n>").unwrap();
    let (n, _) = input.write_fixed(buf.slice(1..8)).await.unwrap();
    assert_eq!(n, 7);
    drop(input);

    let BufResult(res, stale) = (&out).read_fixed(stale).await;
    assert_eq!(res.unwrap_err().kind(), ErrorKind::InvalidInput);
    let BufResult(res, stale) = err.read_fixed(stale).await;
    assert_eq!(res.unwrap_err().kind(), ErrorKind::InvalidInput);
    assert_eq!(&*stale, b"stale");

    let (out, err, status) = futures_util::join!(read_pipe(out), read_pipe(&err), child.wait());
    assert!(
        status.unwrap().success(),
        "{}",
        String::from_utf8_lossy(&err)
    );
    // The test harness also writes progress to stdout.
    assert!(out.windows(10).any(|bytes| bytes == b"out:fixed\n"));
    assert_eq!(&*err, b"err:fixed\n");
}
