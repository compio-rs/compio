//! # Compio
//! A thread-per-core Rust runtime with IOCP/io_uring/polling.
//! The name comes from "completion-based IO".
//! This crate is inspired by [monoio](https://github.com/bytedance/monoio/).
//!
//! ## Quick start
//!
//! Add `compio` as dependency:
//!
//! ```bash
//! cargo add compio --features macros,fs
//! ```
//!
//! Then use the high level APIs provided to perform filesystem & network IO:
//!
//! ```rust
//! use compio::{fs::File, io::AsyncReadAtExt};
//!
//! #[compio::main]
//! async fn main() {
//!     let file = File::open("Cargo.toml").await.unwrap();
//!     let (read, buffer) = file
//!         .read_to_end_at(Vec::with_capacity(1024), 0)
//!         .await
//!         .unwrap();
//!     assert_eq!(read, buffer.len());
//!     let buffer = String::from_utf8(buffer).unwrap();
//!     println!("{}", buffer);
//! }
//! ```
//!
//! ## Observability
//! The `console` feature instruments the runtime for [`tokio-console`], which
//! [`console_subscriber`] then reports to.
//!
//! See [`runtime::console`] for the setup it takes, and for what is reported
//! and what is not.
//!
//! [`tokio-console`]: https://github.com/tokio-rs/console
//! [`console_subscriber`]: https://docs.rs/console-subscriber
// The module is only there with the `runtime` feature, so the link is spelled
// out rather than resolved, like the two above.
//! [`runtime::console`]: https://docs.rs/compio-runtime/latest/compio_runtime/console/

#![cfg_attr(docsrs, feature(doc_cfg))]
#![allow(unused_features)]
#![warn(missing_docs)]
#![deny(rustdoc::broken_intra_doc_links)]
#![doc(
    html_logo_url = "https://github.com/compio-rs/compio-logo/raw/refs/heads/master/generated/colored-bold.svg"
)]
#![doc(
    html_favicon_url = "https://github.com/compio-rs/compio-logo/raw/refs/heads/master/generated/colored-bold.svg"
)]

#[doc(no_inline)]
pub use buf::BufResult;
#[cfg(feature = "arrayvec")]
pub use buf::arrayvec;
#[cfg(feature = "bumpalo")]
pub use buf::bumpalo;
#[cfg(feature = "bytes")]
pub use buf::bytes;
#[cfg(feature = "smallvec")]
pub use buf::smallvec;
#[cfg(feature = "actor")]
#[doc(inline)]
pub use compio_actor as actor;
#[cfg(feature = "compat")]
pub use compio_compat as compat;
#[cfg(feature = "dispatcher")]
#[doc(inline)]
pub use compio_dispatcher as dispatcher;
#[cfg(feature = "fs")]
#[doc(inline)]
pub use compio_fs as fs;
/// Traits and utilities for completion-based IO.
#[cfg(feature = "io")]
pub mod io {
    pub use compio_io::*;
    #[cfg(feature = "runtime")]
    pub use compio_runtime::io::{
        AsyncReadFixed, AsyncReadFixedAt, AsyncReadManaged, AsyncReadManagedAt, AsyncReadMulti,
        AsyncReadMultiAt, AsyncWriteFixed, AsyncWriteFixedAt, AsyncWriteZerocopy,
    };

    /// Ancillary data (control message) support for connected streams.
    #[cfg(feature = "io-ancillary")]
    pub mod ancillary {
        pub use compio_io::ancillary::*;
        #[cfg(feature = "runtime")]
        pub use compio_runtime::io::ancillary::*;
    }
}
#[cfg(feature = "macros")]
pub use compio_macros::*;
#[cfg(feature = "net")]
#[doc(inline)]
pub use compio_net as net;
#[cfg(feature = "process")]
#[doc(inline)]
pub use compio_process as process;
#[cfg(feature = "quic")]
#[doc(inline)]
pub use compio_quic as quic;
#[cfg(feature = "runtime")]
#[doc(inline)]
pub use compio_runtime as runtime;
#[cfg(feature = "signal")]
#[doc(inline)]
pub use compio_signal as signal;
#[cfg(feature = "term")]
#[doc(inline)]
pub use compio_term as term;
#[cfg(feature = "tls")]
#[doc(inline)]
pub use compio_tls as tls;
#[cfg(feature = "ws")]
#[doc(inline)]
pub use compio_ws as ws;
#[cfg(feature = "time")]
#[doc(inline)]
pub use runtime::time;
#[cfg(feature = "native-tls")]
pub use tls::native_tls;
#[cfg(feature = "rustls")]
pub use tls::rustls;
#[doc(inline)]
pub use {compio_buf as buf, compio_driver as driver};
