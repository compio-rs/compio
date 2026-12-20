use compio_buf::{IntoInner, IoBuf, IoBufMutExt};

#[test]
fn uninit_tracks_inner_length() {
    let mut buf = Vec::with_capacity(10).uninit();
    buf.as_inner_mut().extend_from_slice(b"12345678");
    buf.as_inner_mut().reserve(64);
    assert_eq!(buf.begin(), 8);
    assert!(buf.as_init().is_empty());
    buf.extend_from_slice(b"abcd").unwrap();
    assert_eq!(buf.as_inner(), b"12345678abcd");

    buf.as_inner_mut().truncate(2);
    buf.extend_from_slice(b"xy").unwrap();
    assert_eq!(buf.into_inner(), b"12xy");
}

#[test]
fn extend_uninit_twice() {
    let mut buf = Vec::<u8>::with_capacity(16).uninit();
    buf.extend_from_slice(&[1, 2, 3, 4]).unwrap();
    buf.extend_from_slice(&[5, 6, 7, 8]).unwrap();

    assert_eq!(buf.into_inner(), [1, 2, 3, 4, 5, 6, 7, 8]);
}
