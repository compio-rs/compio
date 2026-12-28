//! Runtime-specific async I/O traits for Compio.
//!
//! These traits depend on Compio's buffer pools, fixed buffer pools, or
//! completion model:
//!
//! ### Managed reads
//!
//! - [`AsyncReadManaged`]: Async read returning a managed [`BufferRef`]
//! - [`AsyncReadManagedAt`]: Async positional read returning a managed
//!   [`BufferRef`]
//! - [`ancillary::AsyncReadAncillaryManaged`]: Async read with ancillary data
//!   returning a managed [`BufferRef`]
//!
//! ### Fixed-buffer I/O
//!
//! - [`AsyncReadFixed`] and [`AsyncWriteFixed`]: Stream I/O with a
//!   caller-supplied [`FixedBuf`]
//! - [`AsyncReadFixedAt`] and [`AsyncWriteFixedAt`]: Positional I/O with a
//!   caller-supplied [`FixedBuf`]
//!
//! ### Multishot reads
//!
//! - [`AsyncReadMulti`]: Async read returning a stream of managed [`BufferRef`]
//! - [`AsyncReadMultiAt`]: Async positional read returning a stream of managed
//!   [`BufferRef`]
//! - [`ancillary::AsyncReadAncillaryMulti`]: Async read with ancillary data
//!   returning a stream of managed results
//!
//! ### Zero-copy writes
//!
//! - [`AsyncWriteZerocopy`]: Zero-copy async write
//! - [`ancillary::AsyncWriteAncillaryZerocopy`]: Zero-copy async write with
//!   ancillary data
//!
//! [`BufferRef`]: compio_driver::BufferRef
//! [`FixedBuf`]: compio_driver::FixedBuf

pub mod ancillary;
mod fixed;
mod managed;
mod multi;
mod zerocopy;

pub use fixed::*;
pub use managed::*;
pub use multi::*;
pub use zerocopy::*;
