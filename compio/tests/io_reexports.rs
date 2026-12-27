#[cfg(feature = "io")]
#[test]
fn io_reexports_compile() {
    fn assert_stream_io<T: compio::io::AsyncRead + compio::io::AsyncWrite>() {}
    fn assert_positional_io<T: compio::io::AsyncReadAt + compio::io::AsyncWriteAt>() {}

    assert_stream_io::<std::io::Cursor<Vec<u8>>>();
    assert_positional_io::<Vec<u8>>();
}

#[cfg(all(feature = "io", feature = "runtime"))]
#[test]
fn runtime_io_reexports_match() {
    fn assert_same_managed<T: compio::io::AsyncReadManaged>() {
        fn check<U: compio::runtime::io::AsyncReadManaged>() {}
        check::<T>();
    }

    fn assert_all_runtime_io<T>()
    where
        T: compio::io::AsyncReadManaged
            + compio::io::AsyncReadManagedAt
            + compio::io::AsyncReadFixed
            + compio::io::AsyncReadFixedAt
            + compio::io::AsyncWriteFixed
            + compio::io::AsyncWriteFixedAt
            + compio::io::AsyncReadMulti
            + compio::io::AsyncReadMultiAt
            + compio::io::AsyncWriteZerocopy,
    {
        assert_same_managed::<T>();
    }

    let _ = assert_all_runtime_io::<Dummy>;
    struct Dummy;
    impl compio::runtime::io::AsyncReadManaged for Dummy {
        async fn read_managed(
            &mut self,
            _: usize,
        ) -> std::io::Result<Option<compio::driver::BufferRef>> {
            Ok(None)
        }
    }
    impl compio::runtime::io::AsyncReadManagedAt for Dummy {
        async fn read_managed_at(
            &self,
            _: usize,
            _: u64,
        ) -> std::io::Result<Option<compio::driver::BufferRef>> {
            Ok(None)
        }
    }
    impl compio::runtime::io::AsyncReadFixed for Dummy {
        async fn read_fixed<B: compio::driver::FixedBuf + compio::buf::IoBufMut>(
            &mut self,
            buf: B,
        ) -> compio::BufResult<usize, B> {
            compio::BufResult(Ok(0), buf)
        }
    }
    impl compio::runtime::io::AsyncReadFixedAt for Dummy {
        async fn read_fixed_at<B: compio::driver::FixedBuf + compio::buf::IoBufMut>(
            &self,
            buf: B,
            _: u64,
        ) -> compio::BufResult<usize, B> {
            compio::BufResult(Ok(0), buf)
        }
    }
    impl compio::runtime::io::AsyncWriteFixed for Dummy {
        async fn write_fixed<B: compio::driver::FixedBuf>(
            &mut self,
            buf: B,
        ) -> compio::BufResult<usize, B> {
            compio::BufResult(Ok(0), buf)
        }
    }
    impl compio::runtime::io::AsyncWriteFixedAt for Dummy {
        async fn write_fixed_at<B: compio::driver::FixedBuf>(
            &mut self,
            buf: B,
            _: u64,
        ) -> compio::BufResult<usize, B> {
            compio::BufResult(Ok(0), buf)
        }
    }
    impl compio::runtime::io::AsyncReadMulti for Dummy {
        fn read_multi(
            &mut self,
            _: usize,
        ) -> impl futures_util::Stream<Item = std::io::Result<compio::driver::BufferRef>> {
            futures_util::stream::empty()
        }
    }
    impl compio::runtime::io::AsyncReadMultiAt for Dummy {
        fn read_multi_at(
            &self,
            _: usize,
            _: u64,
        ) -> impl futures_util::Stream<Item = std::io::Result<compio::driver::BufferRef>> {
            futures_util::stream::empty()
        }
    }
    impl compio::runtime::io::AsyncWriteZerocopy for Dummy {
        type BufferReadyFuture<T: compio::buf::IoBuf> = std::future::Ready<T>;
        type VectoredBufferReadyFuture<T: compio::buf::IoVectoredBuf> = std::future::Ready<T>;

        async fn write_zerocopy<T: compio::buf::IoBuf>(
            &mut self,
            buf: T,
        ) -> compio::BufResult<usize, Self::BufferReadyFuture<T>> {
            compio::BufResult(Ok(0), std::future::ready(buf))
        }

        async fn write_zerocopy_vectored<T: compio::buf::IoVectoredBuf>(
            &mut self,
            buf: T,
        ) -> compio::BufResult<usize, Self::VectoredBufferReadyFuture<T>> {
            compio::BufResult(Ok(0), std::future::ready(buf))
        }
    }
}

#[cfg(feature = "io-ancillary")]
#[test]
fn ancillary_reexports_compile() {
    let _buf = compio::io::ancillary::AncillaryBuf::<64>::new();
    let _flags = compio::io::ancillary::ReturnFlags::empty();

    fn assert_io_ancillary<
        T: compio::io::ancillary::AsyncReadAncillary + compio::io::ancillary::AsyncWriteAncillary,
    >() {
    }
    let _ = assert_io_ancillary::<Dummy>;

    #[cfg(feature = "runtime")]
    {
        fn assert_runtime_ancillary<T>()
        where
            T: compio::io::ancillary::AsyncReadAncillaryManaged
                + compio::io::ancillary::AsyncReadAncillaryMulti
                + compio::io::ancillary::AsyncWriteAncillaryZerocopy,
        {
        }
        let _ = assert_runtime_ancillary::<Dummy>;
    }

    struct Dummy;
    impl compio::io::ancillary::AsyncReadAncillary for Dummy {
        async fn read_with_ancillary<T: compio::buf::IoBufMut, C: compio::buf::IoBufMut>(
            &mut self,
            buffer: T,
            control: C,
        ) -> compio::BufResult<(usize, usize, compio::io::ancillary::ReturnFlags), (T, C)> {
            compio::BufResult(
                Ok((0, 0, compio::io::ancillary::ReturnFlags::empty())),
                (buffer, control),
            )
        }

        async fn read_vectored_with_ancillary<
            T: compio::buf::IoVectoredBufMut,
            C: compio::buf::IoBufMut,
        >(
            &mut self,
            buffer: T,
            control: C,
        ) -> compio::BufResult<(usize, usize, compio::io::ancillary::ReturnFlags), (T, C)> {
            compio::BufResult(
                Ok((0, 0, compio::io::ancillary::ReturnFlags::empty())),
                (buffer, control),
            )
        }
    }
    impl compio::io::ancillary::AsyncWriteAncillary for Dummy {
        async fn write_with_ancillary<T: compio::buf::IoBuf, C: compio::buf::IoBuf>(
            &mut self,
            buffer: T,
            control: C,
        ) -> compio::BufResult<usize, (T, C)> {
            compio::BufResult(Ok(0), (buffer, control))
        }

        async fn write_vectored_with_ancillary<
            T: compio::buf::IoVectoredBuf,
            C: compio::buf::IoBuf,
        >(
            &mut self,
            buffer: T,
            control: C,
        ) -> compio::BufResult<usize, (T, C)> {
            compio::BufResult(Ok(0), (buffer, control))
        }
    }
    #[cfg(feature = "runtime")]
    impl compio::runtime::io::AsyncReadManaged for Dummy {
        async fn read_managed(
            &mut self,
            _: usize,
        ) -> std::io::Result<Option<compio::driver::BufferRef>> {
            Ok(None)
        }
    }
    #[cfg(feature = "runtime")]
    impl compio::runtime::io::ancillary::AsyncReadAncillaryManaged for Dummy {
        async fn read_managed_with_ancillary<C: compio::buf::IoBufMut>(
            &mut self,
            _: usize,
            _: C,
        ) -> std::io::Result<
            Option<(
                compio::driver::BufferRef,
                C,
                compio::io::ancillary::ReturnFlags,
            )>,
        > {
            Ok(None)
        }
    }
    #[cfg(feature = "runtime")]
    impl compio::runtime::io::ancillary::AsyncReadAncillaryMulti for Dummy {
        type Return = ();

        fn read_multi_with_ancillary(
            &mut self,
            _: usize,
        ) -> impl futures_util::Stream<Item = std::io::Result<Self::Return>> {
            futures_util::stream::empty()
        }
    }
    #[cfg(feature = "runtime")]
    impl compio::runtime::io::ancillary::AsyncWriteAncillaryZerocopy for Dummy {
        type BufferReadyFuture<T: compio::buf::IoBuf, C: compio::buf::IoBuf> =
            std::future::Ready<(T, C)>;
        type VectoredBufferReadyFuture<T: compio::buf::IoVectoredBuf, C: compio::buf::IoBuf> =
            std::future::Ready<(T, C)>;

        async fn write_zerocopy_with_ancillary<T: compio::buf::IoBuf, C: compio::buf::IoBuf>(
            &mut self,
            buf: T,
            control: C,
        ) -> compio::BufResult<usize, Self::BufferReadyFuture<T, C>> {
            compio::BufResult(Ok(0), std::future::ready((buf, control)))
        }

        async fn write_zerocopy_vectored_with_ancillary<
            T: compio::buf::IoVectoredBuf,
            C: compio::buf::IoBuf,
        >(
            &mut self,
            buf: T,
            control: C,
        ) -> compio::BufResult<usize, Self::VectoredBufferReadyFuture<T, C>> {
            compio::BufResult(Ok(0), std::future::ready((buf, control)))
        }
    }
}
